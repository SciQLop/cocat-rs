//! Event lists published with papers, each from the open repository its authors deposited it
//! in (Zenodo, MASER, figshare, a mission team's site), or, for a list that only exists as a
//! table in a paper's supplement, from a copy converted once and kept here. Every list says
//! whom to cite and under which licence.
//!
//! A list is data: where its files are, and the function that reads one of them into events.
//! A crossing (a single time) is an event whose start and stop are equal.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use cocat_core::model::EventRecord;
use cocat_core::time::Timestamp;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::catcsv;
use super::{Fetched, Provider};

#[cfg(test)]
mod remote_check;
mod vizier;

pub struct Literature;

const NAMESPACE: Uuid = Uuid::from_u128(0x9d4e2a71_3c58_4b0f_a6e1_52f7c8d3b194);
const BUSY_PAUSE: Duration = Duration::from_secs(30);
const MIRROR_ROUNDS: usize = 3;
const MIRROR_PAUSE: Duration = Duration::from_secs(10);
/// How much text an archive may unpack to: a guard against a damaged or hostile one.
const MAX_UNZIPPED: usize = 512 * 1024 * 1024;
const SHARP_FILE: &str = "https://sharp.fmi.fi/wp-content/All_shocks.csv";
const NOAA_PROTON_EVENTS: &str = "https://www.ngdc.noaa.gov/stp/space-weather/interplanetary-data/solar-proton-events/SEP%20page%20code.html";
const SIDC_FLARE: &str = "https://vo-tap.oma.be/tap/sync?REQUEST=doQuery&LANG=ADQL&RESPONSEFORMAT=csv&QUERY=SELECT%20granule_uid%2C%20fl_class%20AS%20class%2C%20fl_starttime%20AS%20start_time%2C%20fl_peaktime%20AS%20peak_time%2C%20fl_endtime%20AS%20end_time%2C%20fl_issuetime%20AS%20issue_time%2C%20fl_locationevaluation_time%20AS%20location_time%2C%20fl_longitude_stonyhurst%20AS%20longitude_deg%2C%20fl_latitude_stonyhurst%20AS%20latitude_deg%20FROM%20sidc_flare.epn_core";
const SIDC_ICME: &str = "https://vo-tap.oma.be/tap/sync?REQUEST=doQuery&LANG=ADQL&RESPONSEFORMAT=csv&QUERY=SELECT%20a.granule_uid%2C%20c.cme_departuretime%20AS%20departure_time%2C%20a.arrivaltime%20AS%20arrival%2C%20a.arrivaltime%20AS%20arrival_time%2C%20a.observedspeed%20AS%20observed_speed_km_s%2C%20g.observationtime%20AS%20impact_time%2C%20g.observedKmax%20AS%20observed_kmax%2C%20a.targetlocation%20AS%20target%20FROM%20sidc_icme_arrival.epn_core%20AS%20a%20JOIN%20link_cme__icme_arrival.epn_links%20AS%20l%20ON%20l.icme_arrival_ref%20%3D%20a.granule_uid%20JOIN%20sidc_cme.epn_core%20AS%20c%20ON%20c.granule_uid%20%3D%20l.cme_ref%20LEFT%20OUTER%20JOIN%20link_cme__geomagnetic_impact.epn_links%20AS%20m%20ON%20m.cme_ref%20%3D%20l.cme_ref%20LEFT%20OUTER%20JOIN%20sidc_geomagnetic_impact.epn_core%20AS%20g%20ON%20g.granule_uid%20%3D%20m.geomagnetic_impact_ref";
const SIDC_CME: &str = "https://vo-tap.oma.be/tap/sync?REQUEST=doQuery&LANG=ADQL&RESPONSEFORMAT=csv&QUERY=SELECT%20granule_uid%2C%20cme_departuretime%20AS%20departure_time%2C%20cme_issuetime%20AS%20issue_time%2C%20cme_backsided%20AS%20backsided%2C%20cme_3d_consolidated_time21_5%20AS%20at_21_5_rs_time%2C%20cme_3d_consolidated_principallongitude%20AS%20longitude_deg%2C%20cme_3d_consolidated_principallatitude%20AS%20latitude_deg%2C%20cme_3d_consolidated_width%20AS%20width_deg%2C%20cme_3d_consolidated_speed%20AS%20speed_km_s%2C%20cme_3d_consolidated_sourcelongitude%20AS%20source_longitude_deg%2C%20cme_3d_consolidated_sourcelatitude%20AS%20source_latitude_deg%20FROM%20sidc_cme.epn_core";
const SIDC_FOLDER: &str = "Literature/Sun/SIDC space weather evaluations";
const SIDC_CREDIT: &str = "Solar Influences Data analysis Center (SIDC), Royal Observatory of Belgium, space weather evaluations by the forecasters on duty, served by the SIDC VO-TAP service, https://vo-tap.oma.be/tap; the service states no licence. In case of doubt, ask the SIDC.";
const CARRINGTON_FILE: &str = "https://cdaweb.gsfc.nasa.gov/pub/event_lists/carrington_event_1859_auroral_sightings/Great_Magnetic_Storm_of_1859_List_of_Auroral_Sightings.csv";

/// One event read from a file: its key within the list, its ends and its attributes.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    id: String,
    start: Timestamp,
    stop: Timestamp,
    attributes: Map<String, Value>,
}

/// Reads one file of a list; `part` picks the list's rows in a file that holds several.
type Read = fn(text: &str, part: &str) -> Result<Vec<Item>, String>;

/// Where a list's events come from.
#[derive(Clone)]
enum Files {
    /// Downloaded on each run; a list spread over several files reads them all.
    Remote(&'static [&'static str]),
    /// A table converted once from a paper's supplement, kept in this crate.
    Kept(&'static str),
    /// The pages an index links to whose link fits `pattern` (see [`linked`]): a year per
    /// page, found again on each run, so a new year is read without a change here.
    Linked {
        index: &'static str,
        pattern: &'static str,
    },
    /// One file served by several mirrors: the first answer `answered` accepts. A mirror can
    /// answer with an error page that is not an HTTP error (VizieR when its database is down),
    /// so the mirrors are tried again, a few times, after a pause.
    Mirrored {
        urls: &'static [&'static str],
        answered: fn(&str) -> Result<(), String>,
    },
    /// The files inside one zip archive whose names fit `pattern` (see [`linked`]), each read
    /// as a file of its own: a deposit that only comes zipped. Downloaded on each run.
    Zipped {
        url: &'static str,
        pattern: &'static str,
    },
    /// Files that only make sense together: downloaded on each run, they reach `read` as one
    /// text, each after a [`FILE_BREAK`].
    Together(&'static [&'static str]),
    /// The answer to `form` posted to `url`, for a site that exports its table only through a
    /// form's button (TUMS): asked on each run, once however many lists read it.
    Posted {
        url: &'static str,
        form: &'static [(&'static str, &'static str)],
    },
}

#[derive(Clone)]
struct List {
    key: &'static str,
    folder: &'static str,
    name: &'static str,
    about: &'static str,
    /// Whom to cite, and the licence.
    credit: &'static str,
    /// Where people read the list at its source.
    url: &'static str,
    files: Files,
    read: Read,
    /// What `read` picks in a file shared by several lists; empty when the file is the list's.
    part: &'static str,
}

const JUNO: &str = "Louis, Hospodarsky, Jackman et al. (2022), Lists of magnetopause and bow shock crossings as measured by Juno/Waves and Juno/MAG, Zenodo, https://doi.org/10.5281/zenodo.7304517, licence CC-BY-4.0; see Louis et al. (2023), JGR, https://doi.org/10.1029/2022JA031155.";
const CASSINI: &str = "Jackman (2022), List of Saturn magnetopause and bow shock crossings by the Cassini spacecraft, Zenodo, https://doi.org/10.5281/zenodo.5913537, licence CC-BY-4.0; see Jackman et al. (2019), JGR, https://doi.org/10.1029/2019JA026628.";
const MESSENGER: &str = "Sun (2026), Lists of Magnetopause and Bow Shock Crossings of Mercury by MESSENGER Spacecraft, Zenodo, https://doi.org/10.5281/zenodo.18236915, licence CC-BY-4.0; see Sun et al. (2020), GRL, https://doi.org/10.1029/2020GL089784.";

const CLUSTER_JETS_FOLDER: &str =
    "Literature/Earth/Cluster subsolar magnetosheath and jets (Pöppelwerth)";
const CLUSTER_JETS: &str = "Pöppelwerth, Koller, Grimmich, Constantinescu, Glebe, Vörös, Temmer, Simon Wedlund and Plaschke (2024), Database: Cluster - subsolar magnetosheath jet data 2000-2023, OSF, https://osf.io/xvdy6, licence CC-BY-4.0; see Pöppelwerth et al. (2024), Cluster: List of Plasma Jets in the Subsolar Magnetosheath, Front. Astron. Space Sci. 11:1388307, https://doi.org/10.3389/fspas.2024.1388307.";

const LLAMAICE_CREDIT: &str = "Kay, C., Davies, E. E., Dumbović, M., Martinić, K., Palmerio, E., Rüdisser, H. T., Weiler, E. & Möstl, C. (2026), Collection, Collation, and Comparison of Near-Earth In Situ CME Boundaries, Space Weather, https://doi.org/10.1029/2025SW004753 (paper CC-BY-4.0); LLAMAICE v1.0 at https://osprei.space/llamaice, which states no licence for the files.";
const LLAMAICE_FOLDER: &str = "Literature/Heliosphere/LLAMAICE near-Earth CMEs (Kay)";
const LLAMAICE_SOURCES: &str = "https://osprei.space/llamadata/otherCats_1.0.dat";

const GARNIER_FOLDER: &str = "Literature/Mars/Martian bow shock crossings (Garnier)";
const GARNIER: &str = "Garnier (2022), Martian shock crossings dataset, Zenodo, https://doi.org/10.5281/zenodo.6240624, licence CC-BY-4.0; see Garnier, Jacquey, Gendre, Génot, Mazelle, Fang, Gruesbeck, Sánchez-Cano and Halekas (2022), The Influence of Crustal Magnetic Fields on the Martian Bow Shock Location: A Statistical Analysis of MAVEN and Mars Express Observations, JGR Space Physics 127, e2021JA030146, https://doi.org/10.1029/2021JA030146.";
const SLAMS_FOLDER: &str = "Literature/Earth/Cluster foreshock SLAMS (Bergman)";
const SLAMS: &str = "Bergman, Karlsson, Wong Chan and Trollvik (2026), Database of Short Large-Amplitude Magnetic Structures (SLAMS) detected by spacecraft 1 of the Cluster mission in the foreshock of Earth, Zenodo, https://doi.org/10.5281/zenodo.21915347, licence CC-BY-4.0; see Bergman, Karlsson, Wong Chan and Trollvik (2025), Statistical Properties of Short Large-Amplitude Magnetic Structures (SLAMS) in the Foreshock of Earth From Cluster Measurements, JGR Space Physics 130, e2024JA033568, https://doi.org/10.1029/2024JA033568.";

const SOLER_FOLDER: &str = "Literature/Sun/SOLER energetic solar eruptions";
const SOLER: &str = "Morosan, Gieseler, Dresing, Warmuth, Mitchell, Bhandari, Bocharova, Farwa, Palmroos, Santala and Vainio (2026), SOLER Catalogues v0.5, Zenodo, https://doi.org/10.5281/zenodo.21370767, licence CC-BY-4.0; SOLER (Energetic Solar Eruptions: Data and Analysis Tools) is funded by the European Union's Horizon Europe programme, grant 101134999.";

const SEEDS_FOLDER: &str = "Literature/Sun/SEEDS automatic CME catalogues";
const SEEDS_CREDIT: &str = "SEEDS CME catalogues, J. Zhang and the SEEDS team, George Mason University, http://spaceweather.gmu.edu/seeds/; see Olmedo, O., Zhang, J., Wechsler, H., Poland, A., and Borne, K. (2008), Automatic Detection and Tracking of Coronal Mass Ejections in Coronagraph Time Series, Solar Physics 248, 485-499, https://doi.org/10.1007/s11207-007-9104-5. The site states no licence. In case of doubt, ask the authors.";

const SID_FOLDER: &str = "Literature/Earth/NOAA sudden ionospheric disturbances";
const SID_CREDIT: &str = "NOAA National Centers for Environmental Information (formerly NGDC), Sudden Ionospheric Disturbances reports, compiled from the reports of contributing stations, https://www.ngdc.noaa.gov/stp/solar/sid.html (US government work, public domain).";
const SID_URL: &str = "https://www.ngdc.noaa.gov/stp/solar/sid.html";
/// The yearly files from 1969, when the reports start following the published columns;
/// `2010b` holds all of `2010` and more.
const SID_FILES: [&str; 46] = [
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1969.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1970.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1971.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1972.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1973.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1974.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1975.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1976.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1977.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1978.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1979.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1980.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1981.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1982.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1983.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1984.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1985.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1986.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1987.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1988.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1989.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1990.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1991.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1992.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1993.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1994.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1995.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1996.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1997.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1998.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1999.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2000.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2001.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2002.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2003.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2004.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2005.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2006.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2007.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2008.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2009.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2010b.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2011b.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2012b.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2013b.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_2014b.txt",
];

/// The yearly files before 1969, in layouts NCEI does not document.
const SID_EARLY_FILES: [&str; 11] = [
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1958.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1959.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1960.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1961.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1962.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1963.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1964.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1965.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1966.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1967.txt",
    "https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/sid-report_1968.txt",
];
const YERMOLAEV_FOLDER: &str = "Literature/Heliosphere/Solar wind types from OMNI (Yermolaev, IKI)";
const YERMOLAEV: &str = "Yermolaev, Nikolaeva, Lodkina and Yermolaev (2009), Catalog of large-scale solar wind phenomena during 1976-2000, Cosmic Research 47, 81-94, https://doi.org/10.1134/S0010952509020014; catalogue kept up to date by the authors at the Space Research Institute (IKI) of the Russian Academy of Sciences, http://www.iki.rssi.ru/omni/ (no licence stated). In case of doubt, ask the authors.";
const YERMOLAEV_URL: &str = "http://www.iki.rssi.ru/omni/";
/// simplify: the authors add a year's file each year; a new one is read once added here. A
/// `Files::Linked` would find it alone, but a year can lack a type, and an empty file fails.
const YERMOLAEV_FILES: [&str; 49] = [
    "http://www.iki.rssi.ru/pub/omni/catalog/1976/1976int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1977/1977int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1978/1978int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1979/1979int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1980/1980int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1981/1981int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1982/1982int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1983/1983int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1984/1984int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1985/1985int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1986/1986int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1987/1987int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1988/1988int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1989/1989int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1990/1990int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1991/1991int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1992/1992int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1993/1993int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1994/1994int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1995/1995int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1996/1996int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1997/1997int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1998/1998int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/1999/1999int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2000/2000int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2001/2001int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2002/2002int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2003/2003int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2004/2004int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2005/2005int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2006/2006int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2007/2007int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2008/2008int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2009/2009int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2010/2010int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2011/2011int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2012/2012int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2013/2013int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2014/2014int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2015/2015int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2016/2016int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2017/2017int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2018/2018int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2019/2019int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2020/2020int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2021/2021int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2022/2022int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2023/2023int.txt",
    "http://www.iki.rssi.ru/pub/omni/catalog/2024/2024int.txt",
];

const SWPC_EVENTS_FOLDER: &str = "Literature/Sun/SWPC edited solar event reports";
const SWPC_EVENTS_CREDIT: &str = "NOAA Space Weather Prediction Center, Edited Solar Events Lists (daily solar event reports), as archived by NOAA NCEI, https://www.ngdc.noaa.gov/stp/space-weather/swpc-products/daily_reports/solar_event_reports/ (US government work, public domain).";
const SWPC_EVENTS_URL: &str =
    "https://www.ngdc.noaa.gov/stp/space-weather/swpc-products/daily_reports/solar_event_reports/";

/// The description of a region list from our own run of the Olshevsky et al. (2021) classifier:
/// it must say first that this is our version, with how the run differs from the paper.
const TOY_EDENS_FOLDER: &str = "Literature/Earth/MMS dayside regions by clustering (Toy-Edens)";
const TOY_EDENS: &str = "Toy-Edens, Mo, Raptis and Turner (2026), 8 years of dayside Magnetospheric Multiscale (MMS) unsupervised clustering plasma regions classifications, Zenodo, https://doi.org/10.5281/zenodo.24281436, licence CC-BY-4.0; see Toy-Edens, Mo, Raptis and Turner (2024), Classifying 8 Years of MMS Dayside Plasma Regions via Unsupervised Machine Learning, JGR Space Physics 129, e2024JA032431, https://doi.org/10.1029/2024JA032431.";
const RADHAKRISHNAN_FOLDER: &str =
    "Literature/Earth/MMS Kelvin-Helmholtz instability events (Radhakrishnan)";
const RADHAKRISHNAN: &str = "Radhakrishnan, Fuselier, Petrinec, Rice, Nykyri, Trattner, Gershman and Burch (2024), Evidence of Plasma Mixing at the Earth's Magnetopause Due To Kelvin Helmholtz Vortices, JGR Space Physics 129, e2024JA032869, https://doi.org/10.1029/2024JA032869, Tables 1 and 2 as corrected on 20 November 2025; copyright AGU (no open licence): the event times and values are given here with this citation.";
const RICHARDSON_FOLDER: &str =
    "Literature/Heliosphere/Solar wind structures since 1963 (Richardson)";
const RICHARDSON: &str = "Richardson (2023-2026), Solar Wind Structure List Since 1963, Harvard Dataverse, https://doi.org/10.7910/DVN/P4X3IZ, licence CC0-1.0; see Richardson and Cane (2012), Near-earth solar wind flows and related geomagnetic activity during more than four solar cycles (1963-2011), J. Space Weather Space Clim. 2, A02, https://doi.org/10.1051/swsc/2012003.";
/// The deposit's file index, whose link leads to the latest version of the list: each version
/// gives the file a new id. Its zip of the whole deposit is slow (about a minute) and has
/// answered with an empty body.
const RICHARDSON_INDEX: &str = "https://dataverse.harvard.edu/api/datasets/:persistentId/dirindex?persistentId=doi:10.7910/DVN/P4X3IZ";
const NGUYEN_FOLDER: &str =
    "Literature/Earth/Bow shock, magnetopause and flows by machine learning (Nguyen)";
const NGUYEN: &str = "Nguyen (2021), gautiernguyen/in-situ_Events_lists: In-situ Events list, v1.0, Zenodo, https://doi.org/10.5281/zenodo.5668298 (licence given as other, open; the repository has no licence file); see Nguyen, Aunai, Michotte de Welle, Jeandet, Lavraud and Fontaine (2022), Massive Multi-Mission Statistical Study and Analytical Modeling of the Earth's Magnetopause, parts 1 to 4, JGR Space Physics 127, https://doi.org/10.1029/2021JA029773, https://doi.org/10.1029/2021JA029774, https://doi.org/10.1029/2021JA030112 and https://doi.org/10.1029/2021JA029776.";
const NGUYEN_ZIP: &str = "https://zenodo.org/api/records/5668298/files/gautiernguyen/in-situ_Events_lists-v1.0.zip/content";
const BELAKHOVSKY_FOLDER: &str = "Literature/Earth/Extreme GICs in north-west Russia (Belakhovsky)";
const BELAKHOVSKY: &str = "Belakhovsky, Pilipenko, Selivanov, Sakharov, Zhang and Kolobov (2026), The Extreme GIC Occurrence During 11 years of Observations in the North-West of Russia, Space Weather 24, e2025SW004575, https://doi.org/10.1029/2025SW004575, Supporting Information S1, Tables 1 and 2; licence CC-BY-NC-ND-4.0: the event times and values are given here with this citation.";
const WIKIPEDIA_SOLAR_STORMS_FOLDER: &str = "Literature/Sun/Wikipedia, List of solar storms";
const WIKIPEDIA_SOLAR_STORMS: &str = "Wikipedia contributors, List of solar storms, revision 1390421296 (9 December 2026), https://en.wikipedia.org/w/index.php?title=List_of_solar_storms&oldid=1390421296, licence CC-BY-SA-4.0: adaptations must keep the same licence. Each event lists the article's sources for it.";
const KOLLER: &str = "Koller (2025), THEMIS Dayside Magnetosheath Intervals and detected Jets 2008 - 2023; SIR and HSS Event Lists 1995-2023, Zenodo, https://doi.org/10.5281/zenodo.13843752, licence CC-BY-4.0; see Koller et al. (2025), Stability of the Earth's Dayside Magnetosheath, JGR Space Physics 130, https://doi.org/10.1029/2025JA034098.";
const TYPE_III: &str = "HELIO Heliophysics Feature Catalogue (Observatoire de Paris), feature TYPE III, code RABAT3 v2.03 (X. Bonnin), https://voparis-helio.obspm.fr/hfc-gui/; method of Lobzin et al. (2009), Space Weather 7, https://doi.org/10.1029/2008SW000425. No licence stated.";
const TYPE_III_ABOUT: &str = "Type III radio bursts found automatically (not checked by hand) in the dynamic spectra by the HELIO Feature Catalogue's RABAT3 code: start and end, the frequency range of the burst's box, peak intensity above background, the code's trust level, and `multiple` when bursts overlap. The catalogue stops at the end of 2011. Converted once from the HFC query service.";
const ALLEN: &str = "Allen et al. (2021), A living catalog of stream interaction regions in the Parker Solar Probe era, A&A 650, A25, https://doi.org/10.1051/0004-6361/202039833 (open access).";
const SODA: &str = "SODA interplanetary shock list, NASA GSFC, https://parker.gsfc.nasa.gov/shocks.html (no licence stated); see Kruparova et al. (2025), ApJL 979, L10, https://doi.org/10.3847/2041-8213/ada558.";
const SODA_ABOUT: &str = "Shocks found by the ShOck Detection Algorithm (SODA) and kept up to date by NASA GSFC: `type` is FF, FR, SF or SR (fast or slow, forward or reverse), the list's quality and `rhs` flags, field and density compression, speed jump, upstream beta, shock angle, Alfvén and magnetosonic Mach numbers, distance in solar radii, HEEQ latitude and longitude, and the driver.";
const SODA_FILE: &str = "https://parker.gsfc.nasa.gov/static_data/soda2/soda.json";
const LASSOS: &str = "LASSOS ICME catalogues, NASA GSFC Heliophysics Science Division, https://science.gsfc.nasa.gov/lassos/ (no licence stated); magnetic obstacle model of Nieves-Chinchilla et al. (2016), ApJ 823, 27, https://doi.org/10.3847/0004-637X/823/1/27.";
const LASSOS_FOLDER: &str = "Literature/Heliosphere/LASSOS ICME catalogues (NASA GSFC)";
const LASSOS_ABOUT: &str = "ICMEs in situ, from the ICME start (its shock when it has one) to its end, kept up to date by the LASSOS working group: magnetic obstacle start and class (Fr flux rope, F- small and F+ large rotation flux rope, Cx complex, E ejecta), its mean field, mean speed and expansion speed (left out when no plasma was measured), distortion parameter, distance in au and whether a shock led it.";

const TUMS_SITE: &str = "https://tums.unam.mx/";
/// The site's "Export table to CSV" button: every row, whatever the page's filters.
const TUMS_EXPORT: &[(&str, &str)] = &[("export_table_to_csv", "Export table to CSV")];
const TUMS_CREDIT: &str = "Acknowledge: \"This paper uses data from the Database of Transient Upstream Mesoscale Structures, generated and maintained by the Universidad Nacional Autónoma de México.\" Also cite the paper in each event's Reference (all at https://tums.unam.mx/Sources). TUMS, https://tums.unam.mx/; no licence stated; its maintainers ask for an electronic copy of each publication that acknowledges it.";

/// One TUMS list: the structures of one type (`*`: the rare ones) seen at one planet.
macro_rules! tums {
    ($planet:literal, $kind:literal, $key:literal, $name:literal, $about:literal) => {
        List {
            key: concat!("tums-", $key),
            folder: concat!("Literature/Upstream structures (TUMS)/", $planet),
            name: concat!($name, " at ", $planet, " (TUMS)"),
            about: concat!(
                $about,
                " From the Database of Transient Upstream Mesoscale Structures (UNAM), which collects them from published lists, read again on each run. ",
                "Each event is the structure's time, as TUMS gives it (no end). `mission` is the spacecraft, `type` TUMS's code for the structure, `reference` and `doi` the paper that listed it, when TUMS names one."
            ),
            credit: TUMS_CREDIT,
            url: TUMS_SITE,
            files: Files::Posted {
                url: TUMS_SITE,
                form: TUMS_EXPORT,
            },
            read: tums,
            part: concat!($planet, ":", $kind),
        }
    };
}

macro_rules! lpp_mms_run {
    ($region:literal) => {
        concat!(
            "Our version, not the authors' catalogue: our own run of the Olshevsky et al. (2021) classifier, made at LPP on 2026-11-16 over all MMS1 FPI fast ion distributions from July 2015 to October 2026, on newer data and libraries than the paper. ",
            "Intervals where MMS1 was in the ", $region, ", as the classifier labels it. ",
            "Run: the authors' code (bitbucket.org/volshevsky/mmslearning, commit 7b93d08) and both published models (trained on 2017-11 and 2017-12), their probabilities averaged; Python 3.11.5, TensorFlow 2.21.0, numpy 2.4.6, pycdfpp 0.20.0; data mms1_fpi_fast_l2_dis-dist, mostly file version v3.4.0. ",
            "Code changes: CDF files read with pycdfpp's cdflib layer instead of cdflib (same arrays); no axis swap, as today's readers already give the order the models expect; no background subtraction, as in the paper's classification. ",
            "Rules: labels smoothed to the most common over 5 samples (about 22 s); a gap over 60 s ends an interval; intervals under 60 s are dropped; only dayside samples (X GSE > 0) are kept, as the models were trained on the dayside and label the tail lobes as solar wind; intervals whose mean probability is under 0.8 are dropped. ",
            "Checked against the human labels of 2017-11 and 2017-12: 97.7% and 97.1% of samples agree. ",
            "`confidence` is the interval's mean probability, `samples` its number of 4.5 s distributions. Converted once from the run's output."
        )
    };
}

const BURKHOLDER: &str = "Burkholder, Chen, Madanian, Nykyri, Romanelli, Sarantos, Sibeck, Verniero, DiBraccio, Gershman, Lindberg and Kincade (2025), Mach Number Scaling of Foreshock Magnetic Fluctuations at Quasi-Parallel Bow Shocks and their Role in Magnetospheric Driving throughout the Solar System, ApJ 980, 7, https://doi.org/10.3847/1538-4357/ada440, licence CC-BY-4.0 (data behind Figure 4).";

/// The end of each Burkholder et al. (2025) description: where the other planets are.
macro_rules! burkholder_others {
    () => {
        "The same study's Earth, Mars and Saturn events are in lists beside this one. Its 62 Mercury events (MESSENGER, 2011) are not published here: in the file every Mercury time has its hour set to 00, so some events end before they start, and the file holds 85 Mercury rows where the paper counts 62. Converted once from the data behind Figure 4 of the paper."
    };
}

const SWARM_EMIC: &str = "Pakhotin, Mann and Ozeke (2026), Swarm-EMIC Research Project - EMIC database, Zenodo, https://doi.org/10.5281/zenodo.19133914, licence CC-BY-4.0; a deliverable of the ESA Swarm-EMIC project, https://eo4society.esa.int/projects/swarm-emic/. Uses Swarm (ESA), CARISMA (Canadian Space Agency) and Van Allen Probes EMFISIS (NASA) data.";

/// The description of a Swarm-EMIC list, for one spacecraft.
macro_rules! swarm_emic_about {
    ($spacecraft:literal, $years:literal, $count:literal, $no_lstar:literal) => {
        concat!(
            "The ", $count, " EMIC waves that the automated Pc1 wave finder of the ESA Swarm-EMIC project (VI3DLabs and University of Alberta) found in the 50 Hz magnetic field of Swarm ", $spacecraft, ", with its 16 Hz electric field and 2 Hz Langmuir probe density, ", $years, ". ",
            "Each event starts at the file's begin time and lasts its `duration_s`. The file keeps begin and end to 8.64 s only (MATLAB datenums to 4 decimals), so a start is known to within about 4 s; the duration is exact. ",
            "Attributes, as the dataset's description defines them: `f_ctr_hz`, the centre frequency, and `f_bw_hz`, the bandwidth (full width at half maximum); `ellipticity` (-1 left-hand circular, 0 linear, +1 right-hand circular); `p2p_min_nt`, `p2p_median_nt` and `p2p_max_nt`, the peak-to-peak amplitudes (nT); `b_min_ctr_nt`, the lowest field along the field line through the event centre, traced with IGRF (the description gives no unit; the values fit nT); `emic_band`, from the frequency against the gyrofrequencies there: above H+, below H+, below He+, below O+, or unknown when the tracing failed; the MLT (h), the McIlwain L (`lm_*`) and L* at the begin, centre and end; and the geographic and CGM latitude and longitude (deg) at the begin and end. ",
            "Flags: `pc1_compressional` and `pc1_transverse`, Pc1 energy in the compressional or transverse field; `pc1_matched`, both within 0.5 Hz; `alfven_wave`, a free-travelling Alfven wave confirmed with the electric and magnetic fields; `carisma_conjugate`, Pc1 energy also at a conjugate CARISMA ground station; `vap_a` and `vap_b`, a conjunction with Van Allen Probe A or B: 0 none, 1 a conjunction, 2 Pc1 waves on both, 3 with matching frequencies. ",
            "A value the file gives as NaN is left out; L* is missing for ", $no_lstar, " of the events. ",
            "The waves of Swarm A, B and C are in lists beside this one. Read on each run from version 19133914 of the Zenodo dataset (March 2026), the version requested. The later version 9 (November 2026) adds an EMIC probability and a Swarm A/C flag, but writes its times with 5 significant digits, to 10 days, so they cannot place an event."
        )
    };
}

const STORM_EMIC: &str = "Whitney Aegerter and Blum (2026), Storm-Time EMIC Waves using Multi-Mission Observations, Zenodo, https://doi.org/10.5281/zenodo.24181300, licence CC-BY-4.0 (study under review); see Whitney Aegerter and Blum (2026), Electromagnetic Ion Cyclotron Waves in the Initial Phase of Geomagnetic Storms, GRL 53, e2026GL123614, https://doi.org/10.1029/2026GL123614; storm list of Pedersen et al. (2024).";

/// The description of a storm-time EMIC list, for one mission.
macro_rules! storm_emic_about {
    ($count:literal, $spacecraft:literal, $note:literal) => {
        concat!(
            "The ", $count, " EMIC waves that Whitney Aegerter and Blum found with an automated algorithm (after Bortnik et al. 2007) in the magnetic field of ", $spacecraft, ", during the 79 geomagnetic storms of September 2015 to October 2019 (from the storm list of Pedersen et al. 2024), when the Van Allen Probes, MMS, THEMIS and GOES all flew. Each storm is split into phases: the 6 hours before it (pre-storm), its initial phase when it has one, its main and its recovery phase. ",
            "The dataset gives the spectral peaks of each wave. Each event here is one wave, from its first peak to its last, so its edges fall on the time steps of the spectra. ",
            "Attributes: `spacecraft`; `wave_id`, as the file names the wave; `storm`, the storm's start date (2017-07-16 holds two storms, the second marked \"second storm\"); `phase`; `peaks`, the number of spectral peaks; the mean, lowest and highest peak frequency, `f_peak_mean_hz`, `f_peak_min_hz` and `f_peak_max_hz`; `f_cp_mean_hz`, the mean local proton gyrofrequency, which places the wave in its band; and at the first peak, the position in GSM (`x_gsm_re`, `y_gsm_re`, `z_gsm_re`, Earth radii), the dipole L (`l_dipole`) and the MLT (`mlt_h`). ",
            $note,
            "The study that uses all phases is under review. The GRL paper of the same authors (2026) analyses the initial phases of 23 of these storms; the dataset has initial phases for 24 (it adds 2016-07-24, and dates the paper's 2016-05-07 storm 2016-05-08), two of them without a wave. The waves of the other missions are in lists beside this one. Converted once from the Wave Text Files of the Zenodo dataset."
        )
    };
}

static LISTS: [List; 350] = [
    List {
        key: "juno-magnetopause",
        folder: "Literature/Jupiter",
        name: "Jupiter magnetopause crossings, Juno (Louis et al. 2023)",
        about: "Crossings of Jupiter's magnetopause by Juno from 2016, seen by Waves and MAG; `direction` in is from the magnetosphere to the magnetosheath. Positions are in Jovian radii.",
        credit: JUNO,
        url: "https://doi.org/10.5281/zenodo.7304517",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/7304517/files/boundary_crossings_caracteristics_MP.csv/content",
        ]),
        read: juno_crossings,
        part: "",
    },
    List {
        key: "juno-bow-shock",
        folder: "Literature/Jupiter",
        name: "Jupiter bow shock crossings, Juno (Louis et al. 2023)",
        about: "Crossings of Jupiter's bow shock by Juno in 2016, seen by Waves and MAG. Positions are in Jovian radii.",
        credit: JUNO,
        url: "https://doi.org/10.5281/zenodo.7304517",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/7304517/files/boundary_crossings_caracteristics_BS.csv/content",
        ]),
        read: juno_crossings,
        part: "",
    },
    List {
        key: "cassini-magnetopause",
        folder: "Literature/Saturn",
        name: "Saturn magnetopause crossings, Cassini (Jackman et al. 2019)",
        about: "Crossings of Saturn's magnetopause by Cassini, 2004-2016; `direction` is in or out. Positions, where given, are in Saturn radii.",
        credit: CASSINI,
        url: "https://doi.org/10.5281/zenodo.5913537",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/5913537/files/Master_BS_MP_Crossing_List_04_16_incCMJcorr_revised_120821.txt/content",
        ]),
        read: cassini_crossings,
        part: "MP",
    },
    List {
        key: "cassini-bow-shock",
        folder: "Literature/Saturn",
        name: "Saturn bow shock crossings, Cassini (Jackman et al. 2019)",
        about: "Crossings of Saturn's bow shock by Cassini, 2004-2016; `direction` is in or out. Positions, where given, are in Saturn radii.",
        credit: CASSINI,
        url: "https://doi.org/10.5281/zenodo.5913537",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/5913537/files/Master_BS_MP_Crossing_List_04_16_incCMJcorr_revised_120821.txt/content",
        ]),
        read: cassini_crossings,
        part: "BS",
    },
    List {
        key: "messenger-bow-shock-in",
        folder: "Literature/Mercury",
        name: "Mercury bow shock, inbound, MESSENGER (Sun)",
        about: "Inbound crossings of Mercury's bow shock by MESSENGER, 2011-2015: from the first to the last crossing; `crossing` is single or multiple.",
        credit: MESSENGER,
        url: "https://doi.org/10.5281/zenodo.18236915",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/18236915/files/Bow_Shock_In_Time_Duration_public_version_WeijieSun_20260113.txt/content",
        ]),
        read: messenger_crossings,
        part: "",
    },
    List {
        key: "messenger-bow-shock-out",
        folder: "Literature/Mercury",
        name: "Mercury bow shock, outbound, MESSENGER (Sun)",
        about: "Outbound crossings of Mercury's bow shock by MESSENGER, 2011-2015: from the first to the last crossing; `crossing` is single or multiple.",
        credit: MESSENGER,
        url: "https://doi.org/10.5281/zenodo.18236915",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/18236915/files/Bow_Shock_Out_Time_Duration_public_version_WeijieSun_20260113.txt/content",
        ]),
        read: messenger_crossings,
        part: "",
    },
    List {
        key: "messenger-magnetopause-in",
        folder: "Literature/Mercury",
        name: "Mercury magnetopause, inbound, MESSENGER (Sun)",
        about: "Inbound crossings of Mercury's magnetopause by MESSENGER, 2011-2015: from the first to the last crossing; `crossing` is single or multiple.",
        credit: MESSENGER,
        url: "https://doi.org/10.5281/zenodo.18236915",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/18236915/files/MagPause_In_Time_Duration_public_version_WeijieSun_20260113.txt/content",
        ]),
        read: messenger_crossings,
        part: "",
    },
    List {
        key: "messenger-magnetopause-out",
        folder: "Literature/Mercury",
        name: "Mercury magnetopause, outbound, MESSENGER (Sun)",
        about: "Outbound crossings of Mercury's magnetopause by MESSENGER, 2011-2015: from the first to the last crossing; `crossing` is single or multiple.",
        credit: MESSENGER,
        url: "https://doi.org/10.5281/zenodo.18236915",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/18236915/files/MagPause_Out_Time_Duration_public_version_WeijieSun_20260113.txt/content",
        ]),
        read: messenger_crossings,
        part: "",
    },
    List {
        key: "wind-akr-bursts",
        folder: "Literature/Earth",
        name: "AKR bursts, Wind/WAVES 1995-2004 (Fogg et al.)",
        about: "Bursts of auroral kilometric radiation picked one by one in Wind/WAVES data; `f_min_khz` and `f_max_khz` bound each burst, the position is Wind's mean in GSE (Earth radii, degrees, hours of local time).",
        credit: "Fogg, Jackman, Waters, Bonnin, Lamy, Cecconi, Issautier, Louis (2023), Bursts of Auroral Kilometric Radiation individually selected from Wind/WAVES data (1995-2004), PADC, https://doi.org/10.25935/ayzp-1833, licence CC-BY-4.0; see Fogg et al. (2022), JGR, https://doi.org/10.1029/2021JA030209.",
        url: "https://doi.org/10.25935/ayzp-1833",
        files: Files::Remote(&[
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_1995.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_1996.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_1997.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_1998.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_1999.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_2000.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_2001.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_2002.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_2003.json",
            "https://maser.obspm.fr/doi/10.25935/ayzp-1833/content/fogg_akr_burst_list_2004.json",
        ]),
        read: akr_bursts,
        part: "",
    },
    List {
        key: "mms-magnetopause-ballerini",
        folder: "Literature/Earth",
        name: "MMS magnetopause crossings (Ballerini et al. 2024)",
        about: "Magnetopause crossings by MMS, 2015-2017, with their hodogram class, mean normals from B and from the ions (GSE), dimensionality and non-gyrotropy indices, and widths. Converted once from the paper's supplementary table.",
        credit: "Ballerini et al. (2024), J. Plasma Phys. 90, 905900612, https://doi.org/10.1017/S0022377824001089, licence CC-BY-4.0 (supplementary material).",
        url: "https://doi.org/10.1017/S0022377824001089",
        files: Files::Kept(include_str!("data/ballerini_2024_magnetopause.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms1-solar-wind-olshevsky-lpp",
        folder: "Literature/Earth/MMS1 regions (Olshevsky classifier, LPP run)",
        name: "MMS1 solar wind, 2015-2026 (LPP run of the Olshevsky et al. 2021 classifier)",
        about: lpp_mms_run!("solar wind"),
        credit: "Classifier and models of Olshevsky et al. (2021), Automated Classification of Plasma Regions Using 3D Particle Energy Distributions, JGR Space Physics 126, e2021JA029620, https://doi.org/10.1029/2021JA029620, code at https://bitbucket.org/volshevsky/mmslearning; run by LPP on MMS FPI data (MMS Science Data Center). Cite the paper and say the list is LPP's run.",
        url: "https://doi.org/10.1029/2021JA029620",
        files: Files::Kept(include_str!(
            "data/olshevsky_2021_mms1_solar_wind_lpp_run.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms1-foreshock-olshevsky-lpp",
        folder: "Literature/Earth/MMS1 regions (Olshevsky classifier, LPP run)",
        name: "MMS1 ion foreshock, 2015-2026 (LPP run of the Olshevsky et al. 2021 classifier)",
        about: lpp_mms_run!("ion foreshock"),
        credit: "Classifier and models of Olshevsky et al. (2021), Automated Classification of Plasma Regions Using 3D Particle Energy Distributions, JGR Space Physics 126, e2021JA029620, https://doi.org/10.1029/2021JA029620, code at https://bitbucket.org/volshevsky/mmslearning; run by LPP on MMS FPI data (MMS Science Data Center). Cite the paper and say the list is LPP's run.",
        url: "https://doi.org/10.1029/2021JA029620",
        files: Files::Kept(include_str!(
            "data/olshevsky_2021_mms1_foreshock_lpp_run.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms1-magnetosheath-olshevsky-lpp",
        folder: "Literature/Earth/MMS1 regions (Olshevsky classifier, LPP run)",
        name: "MMS1 magnetosheath, 2015-2026 (LPP run of the Olshevsky et al. 2021 classifier)",
        about: lpp_mms_run!("magnetosheath"),
        credit: "Classifier and models of Olshevsky et al. (2021), Automated Classification of Plasma Regions Using 3D Particle Energy Distributions, JGR Space Physics 126, e2021JA029620, https://doi.org/10.1029/2021JA029620, code at https://bitbucket.org/volshevsky/mmslearning; run by LPP on MMS FPI data (MMS Science Data Center). Cite the paper and say the list is LPP's run.",
        url: "https://doi.org/10.1029/2021JA029620",
        files: Files::Kept(include_str!(
            "data/olshevsky_2021_mms1_magnetosheath_lpp_run.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms1-magnetosphere-olshevsky-lpp",
        folder: "Literature/Earth/MMS1 regions (Olshevsky classifier, LPP run)",
        name: "MMS1 magnetosphere, 2015-2026 (LPP run of the Olshevsky et al. 2021 classifier)",
        about: lpp_mms_run!("magnetosphere"),
        credit: "Classifier and models of Olshevsky et al. (2021), Automated Classification of Plasma Regions Using 3D Particle Energy Distributions, JGR Space Physics 126, e2021JA029620, https://doi.org/10.1029/2021JA029620, code at https://bitbucket.org/volshevsky/mmslearning; run by LPP on MMS FPI data (MMS Science Data Center). Cite the paper and say the list is LPP's run.",
        url: "https://doi.org/10.1029/2021JA029620",
        files: Files::Kept(include_str!(
            "data/olshevsky_2021_mms1_magnetosphere_lpp_run.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "isgi-sudden-commencements",
        folder: "Literature/Earth/ISGI geomagnetic events",
        name: "Sudden commencements, 1869-2026 (ISGI)",
        about: "Sudden commencements: sharp increases of the horizontal geomagnetic field, from a jump in solar wind dynamic pressure, seen at low-latitude observatories. `type` is SSC (followed by a storm) or SI (sudden impulse), blank before it was given; `mean_rise_time_min` and `mean_amplitude_nt` are averaged over the observatories; `quality_codes` are 0-3 per observatory or record collection (3 or 2: unmistakably an SC; 1: possibly; 0: doubtful; * or -: unknown); `observatories` (from 1975) or `record_collections` (N, S, T, before) name the records used. `status` is definitive or provisional (from 2023). Copied once from the ISGI download service on 2026-11-16; provisional events may still change.",
        credit: "Sudden commencements from the Observatori de l'Ebre (Spain), distributed by ISGI, the International Service of Geomagnetic Indices (https://isgi.unistra.fr); licence CC BY-NC 4.0 (non-commercial use). Acknowledge the Ebre Observatory, ISGI and the contributing magnetic observatories.",
        url: "https://isgi.unistra.fr/events_sc.php",
        files: Files::Kept(include_str!("data/isgi_sudden_commencements.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "isgi-solar-flare-effects",
        folder: "Literature/Earth/ISGI geomagnetic events",
        name: "Solar flare effects, 1970-2026 (ISGI)",
        about: "Solar flare effects: sudden geomagnetic perturbations on the dayside from the ionospheric currents a flare enhances. `quality` is 1 (doubtful), 2 (shape and extent of an SFE) or 3 (a notable SFE); `confirmed` says whether ionospheric or solar data confirmed it (given only in some years); `observatories` reported it. `status` is definitive or provisional. Copied once from the ISGI download service on 2026-11-16; provisional events may still change.",
        credit: "Solar flare effects from the Observatori de l'Ebre (Spain), distributed by ISGI, the International Service of Geomagnetic Indices (https://isgi.unistra.fr); licence CC BY-NC 4.0 (non-commercial use). Acknowledge the Ebre Observatory, ISGI and the contributing magnetic observatories.",
        url: "https://isgi.unistra.fr/events_sfe.php",
        files: Files::Kept(include_str!("data/isgi_solar_flare_effects.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "isgi-quiet-days",
        folder: "Literature/Earth/ISGI geomagnetic events",
        name: "International quietest days (Q-days), 1932-2026 (ISGI)",
        about: "The ten quietest UT days of each month, ranked from the Kp index (sum, sum of squares and maximum of the eight daily values). `rank` is 1 (quietest) to 10; `not_really_quiet` says why a selected day is not truly quiet (Ap above 6, or Kp above 3 once or above 2+ twice). The ranking is relative to the month. Copied once from the ISGI download service on 2026-11-16.",
        credit: "International Q-days from GFZ Potsdam (Matzka et al. 2021, Geomagnetic Kp index, V. 1.0, GFZ Data Services, https://doi.org/10.5880/Kp.0001), distributed by ISGI (https://isgi.unistra.fr); licence CC BY 4.0.",
        url: "https://isgi.unistra.fr/events_qdays.php",
        files: Files::Kept(include_str!("data/isgi_quiet_days.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "isgi-disturbed-days",
        folder: "Literature/Earth/ISGI geomagnetic events",
        name: "International most disturbed days (D-days), 1932-2026 (ISGI)",
        about: "The five most disturbed UT days of each month, ranked from the Kp index (sum, sum of squares and maximum of the eight daily values). `rank` is 1 (most disturbed) to 5; `not_really_disturbed` is yes when the day's Ap is under 20. The ranking is relative to the month. Copied once from the ISGI download service on 2026-11-16.",
        credit: "International D-days from GFZ Potsdam (Matzka et al. 2021, Geomagnetic Kp index, V. 1.0, GFZ Data Services, https://doi.org/10.5880/Kp.0001), distributed by ISGI (https://isgi.unistra.fr); licence CC BY 4.0.",
        url: "https://isgi.unistra.fr/events_qdays.php",
        files: Files::Kept(include_str!("data/isgi_disturbed_days.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "isgi-ck-days",
        folder: "Literature/Earth/ISGI geomagnetic events",
        name: "Quietest CK-days, 1868-2024 (ISGI)",
        about: "Quiet UT days from the aa index of two antipodal observatories. `ck24` judges the day itself (mean aa under 13 nT), `ck48` the 48 hours centred on it; each is really_quiet (C) or quiet (K) from the summed aa weights, blank when the day does not qualify. Copied once from the ISGI download service on 2026-11-16.",
        credit: "Quietest CK-days from EOST (Strasbourg, France), distributed by ISGI, the International Service of Geomagnetic Indices (https://isgi.unistra.fr); licence CC BY-NC 4.0 (non-commercial use).",
        url: "https://isgi.unistra.fr/events_ckdays.php",
        files: Files::Kept(include_str!("data/isgi_ck_days.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cluster-ftes-fear",
        folder: "Literature/Earth",
        name: "Cluster flux transfer events, 2002-2003 (Fear et al. 2012)",
        about: "Flux transfer events seen by Cluster at the magnetopause, used to study how season and IMF clock angle control where FTEs are observed. Each event is the FTE time, to the minute, with the lag applied to ACE data and the lagged IMF in GSM (nT); the IMF is left out where ACE had no data. Converted once from the paper's Data Set S1.",
        credit: "Fear, Palmroth and Milan (2012), Seasonal and clock angle control of the location of flux transfer event signatures at the magnetopause, JGR 117, A04202, https://doi.org/10.1029/2011JA017235, Data Set S1; copyright AGU (no open licence): the event times and values are given here with this citation.",
        url: "https://doi.org/10.1029/2011JA017235",
        files: Files::Kept(include_str!("data/fear_2012_cluster_ftes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sector-boundaries-svalgaard",
        folder: "Literature/Heliosphere",
        name: "Interplanetary sector boundaries from ground magnetometers, 1947-1978 (Svalgaard)",
        about: "Crossings of interplanetary magnetic sector boundaries inferred by Svalgaard from polar-cap magnetometer data. A boundary needs the polarity to hold for about 4 days on each side, so these are large-scale, mostly recurrent boundaries. The list has a 1-day resolution: each event is the 24 hours centred on the listed day, within which the crossing most probably lies. `polarity_change` says from which polarity to which (away from or toward the Sun); `bartels_rotation` and `bartels_day` give the first day of the new sector. Converted once from the NOAA NCEI file.",
        credit: "Svalgaard's list of solar sector boundary crossings, from the NOAA National Centers for Environmental Information (https://www.ngdc.noaa.gov/stp/space-weather/interplanetary-data/sector_boundaries/station_data/Stanford/sector.bnd); NOAA data, public domain.",
        url: "https://www.ngdc.noaa.gov/stp/space-weather/interplanetary-data/sector_boundaries/station_data/",
        files: Files::Kept(include_str!("data/svalgaard_sector_boundaries.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-multiple-xlines-fuselier",
        folder: "Literature/Earth",
        name: "MMS magnetopause crossings with multiple X-lines (Fuselier et al. 2026)",
        about: "Dayside magnetopause crossings by MMS, 2017-2019, used to test whether X-lines form at the maximum magnetic shear location and drift with the magnetosheath flow: IMF Bx/B and clock angle, the distance to the predicted X-line (Earth radii), whether the crossing agrees with that prediction, and whether multiple reconnection shows in the magnetosheath boundary layer (MSBL) and in the low-latitude boundary layer (LLBL). Each event is the crossing time, to the minute. Converted once from Table 1 of the paper.",
        credit: "Fuselier et al. (2026), Multiple Reconnection X-Lines at the Earth's Magnetopause in the Presence of Magnetosheath Flow, JGR Space Physics 131, e2025JA034839, https://doi.org/10.1029/2025JA034839, licence CC-BY-4.0 (Table 1).",
        url: "https://doi.org/10.1029/2025JA034839",
        files: Files::Kept(include_str!("data/fuselier_2026_multiple_xlines.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-foreshock-bubbles-turner",
        folder: "Literature/Earth",
        name: "MMS foreshock bubbles, 2017-2019 (Turner et al. 2020)",
        about: "Ten foreshock bubbles observed by MMS, with ARTEMIS upstream, used to characterise their structure at ion and electron scales. Each event starts at the bubble time, to the minute, and lasts its duration. Attributes join Tables 1 and 2 of the paper: the solar wind Alfvén and fast Mach numbers and beta, the magnetic field (nT) and velocity (km/s) in GSE downstream and upstream of the IMF discontinuity, the discontinuity normal and how it was found, whether the motional electric field points into the discontinuity on either side, the shock or compression at each side, the upstream boundary normal and speed (km/s), the number of magnetic holes in the core, the expansion speed (km/s), size (Earth radii), age (s) and distance travelled since formation (Earth radii). The last event has no multispacecraft analysis (MMS in a string of pearls): its expansion speed, age and distance are not given. Converted once from Tables 1 and 2 of the paper.",
        credit: "Turner, Liu, Wilson et al. (2020), Microscopic, Multipoint Characterization of Foreshock Bubbles With Magnetospheric Multiscale (MMS), JGR Space Physics 125, e2019JA027707, https://doi.org/10.1029/2019JA027707, licence CC-BY-4.0 (Tables 1 and 2).",
        url: "https://doi.org/10.1029/2019JA027707",
        files: Files::Kept(include_str!("data/turner_2020_foreshock_bubbles.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-magnetic-holes-in-foreshock-bubbles-turner",
        folder: "Literature/Earth",
        name: "Magnetic holes inside MMS foreshock bubbles (Turner et al. 2020)",
        about: "Twenty-five deep magnetic holes (|B| < 1 nT) inside the foreshock bubbles of Turner et al. (2020), found in the bubble cores: these are not solar wind magnetic holes. Each event starts at the hole time, to 0.1 s, and lasts its crossing time (0.05 to 0.9 s). Attributes: the hole velocity in GSE and speed (km/s) from multispacecraft timing, the crossing time (s) and the size estimate (km). Converted once from Table 3 of the paper.",
        credit: "Turner, Liu, Wilson et al. (2020), Microscopic, Multipoint Characterization of Foreshock Bubbles With Magnetospheric Multiscale (MMS), JGR Space Physics 125, e2019JA027707, https://doi.org/10.1029/2019JA027707, licence CC-BY-4.0 (Table 3).",
        url: "https://doi.org/10.1029/2019JA027707",
        files: Files::Kept(include_str!("data/turner_2020_magnetic_holes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-foreshock-bubbles-lee",
        folder: "Literature/Earth",
        name: "MMS foreshock bubbles, 2017-2019 (Lee et al. 2023)",
        about: "Twenty-three foreshock bubbles observed by MMS, used to study how they accelerate ions. Each event is the bubble time, to the minute. Attributes, in the paper's order: the bubble number; the depletions inside the bubble as ratios to the ambient values, B_min/B_0, V_X,min/V_X,0 and n_min/n_0; the heating, T_max/T_0; the increased field and density on the compressional boundary, B_max/B_0 and n_max/n_0; the distance from the model bow shock of Merka et al. (2005), D_bs (Earth radii); the solar wind Alfvén Mach number M_A; and the proton flux enhancement during the bubble, (D - B)/B. Nine of these bubbles are also in the Turner et al. (2020) list. Converted once from Table 1 of the paper.",
        credit: "Lee, Sibeck, Omidi et al. (2023), Ion Acceleration by Foreshock Bubbles: Magnetospheric Multiscale Observations, JGR Space Physics 128, e2023JA031770, https://doi.org/10.1029/2023JA031770, Table 1; copyright AGU (no open licence): the event times and values are given here with this citation.",
        url: "https://doi.org/10.1029/2023JA031770",
        files: Files::Kept(include_str!("data/lee_2023_foreshock_bubbles.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "stereo-stealth-cmes-ma",
        folder: "Literature/Sun",
        name: "Stealth CMEs seen by STEREO, 2009 (Ma et al. 2010)",
        about: "Eleven Earth-sided CMEs of 2009 January to August, seen at the limb by one STEREO spacecraft and on the disk by the other, with no low coronal signature on the disk: stealth CMEs, a third of the 34 Earth-sided CMEs of the period. A low coronal signature (LCS) is a sign of the eruption on the solar disk in STEREO/EUVI 171, 195 or 304 A images: a filament eruption, a sigmoid eruption, a flare, an EIT (coronal) wave, a coronal dimming, or a post-eruptive arcade or brightening. Each event is the CME's first appearance in the COR2 field of view (CACTus time). Attributes: the paper's event number; its notes (two asterisks: the CME speed the authors measured by tracking its core is quite reliable, one asterisk: reliable; c: the CACTus record was corrected, mainly its width; a: added to CACTus by the authors); the CACTus position angle, angular width (deg) and speed (km/s) and the STEREO spacecraft seeing it at the limb (mid: not purely at the limb); and the other spacecraft, seeing it on the disk, with its own CACTus entry when it has one; and the CME's character as seen from each side. Converted once from Table 1 of the paper.",
        credit: "Ma, Attrill, Golub and Lin (2010), Statistical Study of Coronal Mass Ejections With and Without Distinct Low Coronal Signatures, ApJ 722, 289-301, https://doi.org/10.1088/0004-637X/722/1/289, no licence stated (Table 1).",
        url: "https://doi.org/10.1088/0004-637X/722/1/289",
        files: Files::Kept(include_str!("data/ma_2010_stealth_cmes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "stereo-cmes-with-lcs-ma",
        folder: "Literature/Sun",
        name: "CMEs with low coronal signatures seen by STEREO, 2009 (Ma et al. 2010)",
        about: "Twenty-three Earth-sided CMEs of 2009 January to August, seen at the limb by one STEREO spacecraft and on the disk by the other, whose eruption shows on the disk: the counterpart of the stealth CMEs of the same paper. A low coronal signature (LCS) is a sign of the eruption on the solar disk in STEREO/EUVI 171, 195 or 304 A images: a filament eruption, a sigmoid eruption, a flare, an EIT (coronal) wave, a coronal dimming, or a post-eruptive arcade or brightening. Each event is the CME's first appearance in the COR2 field of view (CACTus time). Attributes: the paper's event number; its notes (two asterisks: the CME speed the authors measured by tracking its core is quite reliable, one asterisk: reliable; c: the CACTus record was corrected, mainly its width; a: added to CACTus by the authors); the CACTus position angle, angular width (deg) and speed (km/s) and the STEREO spacecraft seeing it at the limb (mid: not purely at the limb); and the other spacecraft, seeing it on the disk, with its own CACTus entry when it has one; and the low coronal signatures identified. Converted once from Table 2 of the paper.",
        credit: "Ma, Attrill, Golub and Lin (2010), Statistical Study of Coronal Mass Ejections With and Without Distinct Low Coronal Signatures, ApJ 722, 289-301, https://doi.org/10.1088/0004-637X/722/1/289, no licence stated (Table 2).",
        url: "https://doi.org/10.1088/0004-637X/722/1/289",
        files: Files::Kept(include_str!("data/ma_2010_cmes_with_lcs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "voyager2-hcs-crossings-choi",
        folder: "Literature/Heliosphere",
        name: "Heliospheric current sheet crossings by Voyager 2, 1977-1990 (Choi and Lee 2025)",
        about: "The 188 crossings of the heliospheric current sheet Voyager 2 observed from 1 to 33.6 au, 1977 to 1990, in 48 s magnetic field data, each fitted with a Harris current sheet model. Each event runs from the crossing's start to its end as the table gives them; for five crossings (14, 23, 43, 48, 52) the table's end comes before its start, so the event runs from the earlier to the later time and `end_before_start` says so. Attributes: the paper's sequence number, the crossing time at the sheet's centre, the Euler angles alpha and beta of the sheet normal relative to the local frame (rad), and the amplitude of the magnetic field change (nT). Converted once from the machine-readable Table 2 of the paper.",
        credit: "Choi and Lee (2025), Heliospheric Current Sheet Crossings Observed by Voyager 2 across 1-33.6 au, ApJ 987, 59, https://doi.org/10.3847/1538-4357/adde44, licence CC-BY-4.0 (Table 2).",
        url: "https://doi.org/10.3847/1538-4357/adde44",
        files: Files::Kept(include_str!("data/choi_2025_voyager2_hcs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sbcross-sector-boundary-crossings",
        folder: "Literature/Heliosphere",
        name: "Sector boundary crossings at L1, 1995-2025 (SBCross, Heinemann et al. 2026)",
        about: "The SBCross catalog: 1,076 crossings of heliospheric sector boundaries (the heliospheric current sheet, its plasma sheet and surrounding halo) found automatically near Earth from 1995 to 2025, in Wind/3DP 255 eV suprathermal electron pitch angle distributions and the magnetic field azimuth of hourly OMNI data; the successor of Svalgaard's list. Each event runs from the crossing's start to its end, to the hour. Attributes: the polarity change (+,- or -,+); the duration (h) and thickness (km); the average and spread of the solar wind speed (km/s), density and peak density (cm^-3), magnetic field (nT) and plasma beta; the confidence (high: found in both the electron and the field data; moderate: only in the electron data; low: only in the field data); and whether a CME of the Richardson and Cane list is associated (within 12 h), with `cme_position` before, after or overlapping. Read on each run from the static dataset on Zenodo; https://sbcross.helsinki.fi keeps it up to date but did not answer when this list was made.",
        credit: "Heinemann, Temmer, Owens, Kilpua, Farrugia and Price (2026), Detection and Statistics of Large-scale Sector Boundary Crossings in the Solar Wind: The SBCross Catalog, ApJ 1012, 160, https://doi.org/10.3847/1538-4357/aeb926 (licence CC-BY-4.0); dataset https://doi.org/10.5281/zenodo.22078280, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.22078280",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/22078280/files/event_summary_v3_19082026.csv/content",
        ]),
        read: sbcross,
        part: "",
    },
    List {
        key: "wso-hcs-tilt",
        folder: "Literature/Sun",
        name: "Tilt angle of the heliospheric current sheet, WSO, per Carrington rotation",
        about: "The maximum latitude the computed heliospheric current sheet reaches in each Carrington rotation since 1976, from the Wilcox Solar Observatory, read again on each run. Each event is one rotation, from its start to the next rotation's start (the last one lasts a synodic rotation, 27.2753 days); `carrington_rotation` is its number. Two potential field models: the radial model, with a radial boundary condition at the photosphere and a source surface at 3.25 solar radii, gives r_av_deg, r_n_deg and r_s_deg (the average, northern and southern extent, degrees); the classic model, with a line-of-sight boundary condition and a polar field correction, gives l_av_deg, l_n_deg and l_s_deg, which WSO says probably give the better estimate. WSO warns that the last rotation may rest on incomplete data.",
        credit: "Wilcox Solar Observatory, Computed Tilt Angle of the Heliospheric Current Sheet, http://wso.stanford.edu/Tilts.html (no licence stated); cite Hoeksema (1995), The Large-Scale Structure of the Heliospheric Current Sheet During the Ulysses Epoch, Space Science Reviews 72, 137-148, https://doi.org/10.1007/BF00768770.",
        url: "http://wso.stanford.edu/Tilts.html",
        files: Files::Remote(&["http://wso.stanford.edu/Tilts.html"]),
        read: wso_tilts,
        part: "",
    },
    List {
        key: "geotail-bbfs-devanandan",
        folder: "Literature/Earth",
        name: "Bursty bulk flows seen by Geotail, 1994-2022 (Devanandan et al. 2026)",
        about: "The 2,186 earthward bursty bulk flows (BBFs) of the Geotail plasma sheet that Devanandan et al. (2026) used to compare storm-time and quiet-time BBFs, in 12 s MGF and LEP data. A BBF is an interval where the X component of the ion velocity perpendicular to the field stays above 100 km/s, reaching 250 km/s at least once, with ion beta above 0.5 and ion density below 5 cm^-3, within 15 Earth radii of the Sun-Earth line in Y and 15 to 31 Earth radii down the tail in X (GSM aberrated by the Earth's orbital motion). The list keeps only the BBFs fit for the paper's superposed epoch analysis: no other BBF in the 5 min before the zero epoch, and beta above 0.5 for 5 min on each side of it. Each event runs from the interval's start to its end as the file gives them; 48 intervals start and end at the same time, kept as printed. `zero_epoch_time` is the epoch of the superposed analysis: the last point below 150 km/s before the velocity exceeds 250 km/s; it can fall after the interval's start. The paper sorts the BBFs into storm main phase (86), recovery phase (230) and non-storm time (1,870) with the storm list of Raptis et al.; the file does not carry that split. Read on each run from the dataset on Zenodo.",
        credit: "Devanandan, Keesee, Raptis, Ohtani, Merkin and Gkioulidou (2026), Statistical Characteristics of Stormtime Bursty Bulk Flows, GRL 53, e2025GL119632, https://doi.org/10.1029/2025GL119632 (licence CC-BY-4.0); dataset Devanandan and Raptis (2025), List of BBFs from Geotail data (1994-2022), Zenodo, https://doi.org/10.5281/zenodo.17902904, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.17902904",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/17902904/files/BBF_intervals_geotail_revised.csv/content",
        ]),
        read: geotail_bbfs,
        part: "",
    },
    List {
        key: "themis-bbfs-feng",
        folder: "Literature/Earth",
        name: "Bursty bulk flows seen by THEMIS, 2007-2023 (Feng et al. 2025)",
        about: "3,207 bursty bulk flows (BBFs) of the THEMIS plasma sheet, found with the usual criteria and checked by eye, an update of the list of Feng and Yang (2023): -20 <= X <= -6 Earth radii, |Y| <= 10 Earth radii (GSM), plasma beta above 0.5, Bz above 0 nT, and the X component of the ion velocity perpendicular to the field at or above 200 km/s. Feng et al. (2025) use them to train a machine-learning prediction of BBF properties. Every event lasts exactly 12 minutes: it is the list's window around the BBF, not the BBF's own duration, which the paper measures separately (from the first to the last time the perpendicular ion velocity exceeds 50 km/s) and does not list. Windows of the same probe can overlap. Attributes: the list's sequence number and the THEMIS probe (A to E). Converted once from Supplementary Table 1 (Data Sheet 2) of the paper.",
        credit: "Feng, Yang, Bortnik, Wang and Liu (2025), Predicting characteristics of bursty bulk flows in Earth's plasma sheet using machine learning techniques, Frontiers in Astronomy and Space Sciences 12, 1582607, https://doi.org/10.3389/fspas.2025.1582607, licence CC-BY-4.0 (Supplementary Table 1).",
        url: "https://doi.org/10.3389/fspas.2025.1582607",
        files: Files::Kept(include_str!("data/feng_2025_themis_bbfs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-duskside-oxygen-zeng",
        folder: "Literature/Earth",
        name: "Energetic O+ at the duskside magnetopause during intense substorms, MMS 2015-2016 (Zeng et al. 2020)",
        about: "57 crossings of the duskside magnetopause boundary layer by MMS in its phase 1, during intense substorms (AE above 500 nT over the crossing), with the energetic oxygen ions (1-40 keV) measured by HPCA on MMS4. The crossings were found in the MMS quicklook plots, then the boundary layer was picked on detailed plots. Each event runs from the start to the end of the boundary layer crossing, to the minute. Attributes are means over the crossing: the O+ density (1-40 keV) and the H+ density (1 eV-40 keV), n_o_cm3 and n_h_cm3 (cm^-3); the O+ and H+ fluxes near 1, 10, 20 and 35 keV (cm^-2 s^-1 sr^-1 eV^-1); the MMS4 position in GSM (Earth radii); from OMNI, the IMF Bx, By, Bz (nT, GSM), the solar wind dynamic pressure psw_npa (nPa) and the AE index (nT); and the substorm phase, expansion (26 events) or recovery (31), found from the AU, AL and AE indices. Converted once from Table S1 of the paper's supplement.",
        credit: "Zeng, Duan, Wang, Dai, Fuselier, Burch, Torbert, Giles and Russell (2020), Magnetospheric Multiscale observations of energetic oxygen ions at the duskside magnetopause during intense substorms, Ann. Geophys. 38, 123-135, https://doi.org/10.5194/angeo-38-123-2020, licence CC-BY-4.0 (Table S1 of the supplement).",
        url: "https://doi.org/10.5194/angeo-38-123-2020",
        files: Files::Kept(include_str!("data/zeng_2020_mms_duskside_oxygen.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-fast-flows-li",
        folder: "Literature/Earth",
        name: "Earthward fast flows seen by THEMIS A, D and E, 2008-2018 (Li et al. 2021)",
        about: "The 9,570 earthward fast flows of Li et al. (2021), in the nightside magnetotail (radial distance above 6 Earth radii, 19 to 5 h MLT, outside eclipses). A fast flow has at least one sample of the perpendicular ion velocity in the XY plane above 150 km/s; it starts and ends at the first and last time the earthward perpendicular velocity exceeds 120 km/s, and bursts less than 5 min apart are one flow. Each event runs from the flow's start for its duration. The list holds every flow, not only the 5,151 of the central plasma sheet (beta above 0.5 and Bz/Bxy above 0.5) the paper's statistics use, and it does not say which flows the paper ties to a substorm onset. Attributes, as the files name them, in seconds, nT, km/s and mV/m: duration_s (the flow's duration); dt_bz_s (the Bz ramp: from the steepest rise of the 1-min smoothed Bz to its peak); dt_bz_flow_s (from the flow's start to that steepest rise, 25 s on average); vi_max_km_s (peak velocity); bz_before_nt and bz_max_nt (Bz before the flow and at its peak); bz_int_nt_s (the integrated Bz increase); beta_avg; temp_avg (mean temperature; the files give no unit); mpb_avg_nt2 (mean MPB index, nT^2); ey_int_mv_m_s and ey_int_ng_mv_m_s (the time integral of the positive and of the negative Ey = -(V x B)y over the flow: times one Earth radius, ey_int_mv_m_s is the earthward magnetic flux transport per Earth radius); and the probe position in GSM (Earth radii). Checked against the paper's case study of 17 March 2010 (THEMIS A, 04:12 UT: 4 min, 673 nT s = 11 nT min, 4.6 MWb per Earth radius). Converted once from the yearly files of the authors' figshare deposit, the version the paper counts; the deposit's later `refined_20210224` folder drops 439 flows without saying why and cuts the Z position off.",
        credit: "Li, Chu, Bortnik, Weygand, Wang, Liu, McPherron and Kellerman (2021), Characteristics of Substorm-Onset-Related and Nonsubstorm Earthward Fast Flows and Associated Magnetic Flux Transport: THEMIS Observations, JGR Space Physics 126, e2020JA028313, https://doi.org/10.1029/2020JA028313; dataset Li and Chu (2021), figshare, https://doi.org/10.6084/m9.figshare.14109557.v1, licence CC-BY-4.0.",
        url: "https://doi.org/10.6084/m9.figshare.14109557.v1",
        files: Files::Kept(include_str!("data/li_2021_themis_fast_flows.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mpb-substorm-onsets-li",
        folder: "Literature/Earth",
        name: "Substorm onsets from the midlatitude positive bay index, 1991-2019 (Li et al. 2021)",
        about: "57,635 substorms found in the midlatitude positive bay (MPB) index: the moving variance of the H and D perturbations at 20 to 53 midlatitude INTERMAGNET stations (20 to 52 degrees magnetic latitude), after Chu, McPherron, Hsu and Angelopoulos (2015). A substorm is a peak of the index above 25 nT^2, at least 30 min after the previous one (the deposit's readme adds a prominence of 15 nT^2 and a width of 10 min). Each event runs from the onset, where the index's second derivative peaks (its elbow), to the end, the first local minimum after the index falls below 25 nT^2. Attributes: the peak time and the peak value of the index, mpb_peak_nt2 (nT^2). Li et al. (2021) use the list to tie THEMIS fast flows to substorm onsets. The MPB index itself, also in the deposit, is a time series rather than a list of events, so it is not here. Converted once from `onset_v1.txt` of the authors' figshare deposit.",
        credit: "Li, Chu, Bortnik, Weygand, Wang, Liu, McPherron and Kellerman (2021), Characteristics of Substorm-Onset-Related and Nonsubstorm Earthward Fast Flows and Associated Magnetic Flux Transport: THEMIS Observations, JGR Space Physics 126, e2020JA028313, https://doi.org/10.1029/2020JA028313; dataset Li and Chu (2021), figshare, https://doi.org/10.6084/m9.figshare.14109557.v1, licence CC-BY-4.0; method of Chu, McPherron, Hsu and Angelopoulos (2015), JGR Space Physics 120, 2808-2818, https://doi.org/10.1002/2015JA021104.",
        url: "https://doi.org/10.6084/m9.figshare.14109557.v1",
        files: Files::Kept(include_str!("data/li_2021_mpb_substorm_onsets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "pdbm-cme-icme-pairs",
        folder: "Literature/Heliosphere",
        name: "Earth-directed CMEs and their ICMEs, with drag-based model fits, 1997-2018 (PDBM database, Mugatwala et al. 2024)",
        about: "213 CME-ICME pairs: an Earth-directed CME seen by SOHO/LASCO and the ICME it became at L1, chosen to fit the hypotheses of the drag-based model (an isolated CME in a steady solar wind beyond 20 solar radii), with the model's inversion. Each event runs from the CME's first appearance in the LASCO C2/C3 coronagraphs (`LASCO_Start`) to the ICME's plasma arrival at L1 (`Arrival_Date`): the propagation. Every ICME is one of the Richardson and Cane ICME list (arrival time and speed, plasma duration, Bz, Dst), and every CME one of the SOHO/LASCO CDAW catalogue (`LASCO_Date`, which for 29 CMEs is 10 min to 1.5 h before `LASCO_Start`; speed, position angle, width, halo class, mass). Of the 213 pairs, 131 take the CME Richardson and Cane associate with the ICME, 76 add one where their list names none, and 6 take another. Attributes, as the database names them: `Start_Date` (the CME at 20 solar radii) and the transit time to L1 (h); the de-projected speed v_r (km/s) and its statistical estimate v_r_stat; the most likely source on the disk, Theta_source and Phi_source (arcsec), its uncertainty and plane-of-sky angle; the relative width (rad) and acceleration (m/s^2); the solar wind type; and the drag-based model results: the solar wind speed and drag parameter from the exact inversion (Analyitic_w, km/s; Analyitic_gamma, 1/km) and from the probabilistic model's statistical fits, the simulated transit time and arrival speed, and the fit quality (`Fitting`, `Fitting(AR)`; 18 pairs have no solution). -9999 in the file means no value and is left out. Read on each run from version 3.1 of the database on Zenodo.",
        credit: "Mugatwala, Chierichini, Francisco, Napoletano, Foldes, Giovannelli, De Gasperis, Camporeale, Erdélyi and Del Moro (2024), A catalogue of observed geo-effective CME/ICME characteristics, J. Space Weather Space Clim. 14, 6, https://doi.org/10.1051/swsc/2024004 (licence CC-BY-4.0); dataset PDBM-project-for-ICMEs v3.1, Zenodo, https://doi.org/10.5281/zenodo.8063404, licence stated only as \"other-open\" (no named licence); probabilistic drag-based model of Napoletano et al. (2018), J. Space Weather Space Clim. 8, A11, https://doi.org/10.1051/swsc/2018003. The ICMEs come from Richardson and Cane (http://www.srl.caltech.edu/ACE/ASC/DATA/level3/icmetable2.htm), the CMEs from the SOHO/LASCO CME catalog at CDAW (https://cdaw.gsfc.nasa.gov/CME_list/).",
        url: "https://doi.org/10.5281/zenodo.8063404",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/8063404/files/CME_database_V3.1.csv/content",
        ]),
        read: pdbm_cmes,
        part: "",
    },
    List {
        key: "isolated-substorms-nair",
        folder: "Literature/Earth",
        name: "Isolated substorms with their growth phase, 2010-2023 (Nair and Holappa 2026)",
        about: "2,374 isolated substorms found after the method of Milan et al. (2021), from OMNI solar wind data, the AL and AU indices and the polar cap size from AMPERE field-aligned currents (not SuperMAG). The growth phase starts with a southward turning of the IMF that drives the solar wind coupling function above its threshold, with no ongoing activity in AL or AU, and the polar cap grows; it ends at the onset, when AL rises against AU. Each event runs from the growth phase start to the onset, to the minute; `growth_min` is the growth phase duration. This is the authors' full list: the 1,345 substorms of the paper are a subset it does not mark (growth phase of at least 60 min, which 1,839 of these have, and an AL peak within 30 min of the onset). One onset is listed twice. Read on each run from the dataset on Zenodo.",
        credit: "Nair, Holappa, Vanhamäki and Milan (2026), Evolution of Open Magnetic Flux During Substorms: The Effects of Dipole Tilt Angle, GRL 53, e2025GL121029, https://doi.org/10.1029/2025GL121029 (licence CC-BY-4.0); dataset Nair and Holappa (2026), Substorm list 2010-2023, Zenodo, https://doi.org/10.5281/zenodo.18922921, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.18922921",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/18922921/files/substorm_list.csv/content",
        ]),
        read: nair_substorms,
        part: "",
    },
    List {
        key: "sophie-ept80-substorm-phases",
        folder: "Literature/Earth",
        name: "Substorm phases from SuperMAG SML/SMU, SOPHIE EPT 80, 1990-2022 (Forsyth et al.)",
        about: "235,120 substorm phases found by SOPHIE (Substorm Onsets and Phases from Indices of the Electrojet, Forsyth et al. 2015) in the SuperMAG SML and SMU auroral electrojet indices, with an expansion percentile threshold (EPT) of 80: growth (energy input), expansion and recovery phases, from 1990 to 2022. Each event is one phase, from its start to the next phase's start (the last one is a moment). Attributes: `phase`; `smu_flag`, true when SMU changes like SML during an expansion, which may mean a convection enhancement rather than a substorm; the MLT (h) and magnetic latitude (deg) of the SuperMAG station giving SML at the phase's start; and SML's change over the phase and value at its end (nT). The file repeats two rows of 2022-07-07 (00:15 and 00:36, with no station and an overflowed SML, `*******`); they are read once, and an overflowed value is left out. Licence CC BY-NC-SA 4.0: no commercial use, and adaptations must keep the same licence. Made for Lazzeri et al. (submitted to JGR); read on each run from the authors' deposit at the UCL Research Data Repository.",
        credit: "Forsyth, Lazzeri and Samsonov (2024), Substorm Onsets and Phases (SOPHIE), 1990-2022, EPT 80, UCL Research Data Repository, https://doi.org/10.5522/04/25671921.v1, licence CC-BY-NC-SA-4.0; method of Forsyth, Rae, Coxon, Freeman, Jackman, Gjerloev and Fazakerley (2015), A new technique for determining Substorm Onsets and Phases from Indices of the Electrojet (SOPHIE), JGR Space Physics 120, https://doi.org/10.1002/2015JA021343. Data source: SuperMAG (Gjerloev 2012, https://doi.org/10.1029/2012JA017683; SML/SMU indices, Newell and Gjerloev 2011, https://doi.org/10.1029/2011JA016779); acknowledge the SuperMAG collaborators, https://supermag.jhuapl.edu/info/?page=acknowledgement.",
        url: "https://doi.org/10.5522/04/25671921.v1",
        files: Files::Remote(&["https://ndownloader.figshare.com/files/45803754"]),
        read: sophie,
        part: "",
    },
    List {
        key: "sophie-m-substorm-phases",
        folder: "Literature/Earth",
        name: "Substorm phases from SuperMAG SML/SMU, SOPHIE-M, 2010-2021 (Bower et al. 2025)",
        about: "47,159 phases of the SOPHIE-M list: the SOPHIE substorm list of Forsyth et al. (2015) at an expansion percentile threshold of 90, from the SuperMAG SML and SMU indices, reworked by Bower et al. (2025) into quiet, growth, expansion, recovery and multiple intensification phases, from 2010 to 2021. It is more selective than the SOPHIE EPT 80 list beside it: 10,881 expansions against 31,053 there for the same years, 7,298 of them starting within 5 min of one there. Each event is one phase, from its start to the next phase's start; a quiet phase is a moment, as growth starts the same minute (the last phase is a moment too). Attributes: `phase` and `smu_flag` (true when SMU changes like SML during the expansion, from the SOPHIE EPT 90 list). The file's legend says phase 2 is the recovery and 3 the expansion; its data say the opposite (phases run growth, 2, 3; phase 2 lasts 13 min at the median, as SOPHIE's expansions, and starts with them), so here 2 is the expansion and 3 the recovery. Read on each run from the authors' deposit at the University of Leicester.",
        credit: "Bower, Imber and Milan (2025), SOPHIE-M substorm list, University of Leicester, https://doi.org/10.25392/leicester.data.28143227.v1, licence CC-BY-4.0; method of Bower, Milan, Imber, Schillings, Fleetham, Beggan and Gjerloev (2025), Asymmetry in the Ring Current During Geomagnetic Disturbances, JGR Space Physics 130, e2024JA033492, https://doi.org/10.1029/2024JA033492; SOPHIE of Forsyth et al. (2015), https://doi.org/10.1002/2015JA021343. Data source: SuperMAG (Gjerloev 2012, https://doi.org/10.1029/2012JA017683; SML/SMU indices, Newell and Gjerloev 2011, https://doi.org/10.1029/2011JA016779); acknowledge the SuperMAG collaborators, https://supermag.jhuapl.edu/info/?page=acknowledgement.",
        url: "https://doi.org/10.25392/leicester.data.28143227.v1",
        files: Files::Remote(&["https://ndownloader.figshare.com/files/51500090"]),
        read: sophie_m,
        part: "",
    },
    List {
        key: "bbf-swarm-radar-conjunctions-george-preprint",
        folder: "Literature/Earth",
        name: "Triple conjunctions of magnetotail BBFs, Swarm and a radar, 2017-2023 (George et al. 2026, preprint)",
        about: "From a preprint, not yet peer reviewed: this list will be updated when the reviewed paper is out. 13 triple conjunctions between a bursty bulk flow (BBF) detected in the magnetotail (10 by THEMIS, from the list of George 2026, and 3 by MMS, from the 2,394 BBFs of Richard et al. 2022), a Swarm satellite and an operating radar (the Poker Flat incoherent scatter radar, PFISR, or the EISCAT radar at Tromsø). A conjunction needs the BBF's magnetic footpoint (the centroid of four Tsyganenko models) within 400 km of the radar, and a Swarm satellite passing within 400 km of the same radar within 10 min. Each event runs over the BBF detection, to the minute. Attributes: the spacecraft that saw the BBF; the Swarm satellite and the radar; the BBF's position at the middle of the detection, GSM (Earth radii); the smallest distance between the footpoint and the radar during the BBF (km); and the time Swarm was within 400 km of the radar. Converted once from Table A1 of the preprint. The authors' Zenodo dataset (https://doi.org/10.5281/zenodo.20448704) holds all the BBF-radar and Swarm-radar conjunctions.",
        credit: "George, Dimmock, Lanabere, Vanhamäki, Virtanen, Aikio, Blagau, Marghitu, Myllymaa, Tesfaw, Buchert and Shumko (2026), Bursty bulk flow ionospheric impacts from triple-conjunctive observations, EGUsphere preprint (submitted to Annales Geophysicae, not yet peer reviewed), https://doi.org/10.5194/egusphere-2026-3108, licence CC-BY-4.0 (Table A1).",
        url: "https://doi.org/10.5194/egusphere-2026-3108",
        files: Files::Kept(include_str!(
            "data/george_2026_triple_conjunctions_preprint.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "refined-magnetopause-crossings-klingenstein",
        folder: "Literature/Earth",
        name: "Refined magnetopause crossings, THEMIS and Cluster 2003-2022 (Klingenstein et al. 2026)",
        about: "41,965 magnetopause crossings refined by hand from the THEMIS (2007 to mid-2022) and Cluster (C1 and C3) lists of Grimmich et al. (2023, 2024) beside it, most in the subsolar region (zenith angle below 30 degrees): 40,875 by THEMIS and 1,090 by Cluster, from 2003 (the file's header says Cluster from 2001; its first crossing is in 2003). 98% of them are within 5 min of a crossing by the same probe in the Grimmich lists: a checked subset with refined times, and with the direction of each crossing added. Each event is the crossing's time (UTC). Attributes: the probe; the direction, magnetosphere to magnetosheath or magnetosheath to magnetosphere; `group`, the file's numeric group identifier (in practice one magnetopause encounter, about 0.6 h long at the median, by one or several probes); and the spacecraft's radial distance r_sc_re (Earth radii). Read on each run from the dataset on Zenodo.",
        credit: "Klingenstein, Ramesh, Grimmich and Plaschke (2026), Refined magnetopause crossings from THEMIS and Cluster, Zenodo, https://doi.org/10.5281/zenodo.23394008, licence CC-BY-4.0; from the crossing lists of Grimmich et al. (2023), https://doi.org/10.17605/OSF.IO/B6KUX, and Grimmich et al. (2024), https://doi.org/10.17605/OSF.IO/PXCTG.",
        url: "https://doi.org/10.5281/zenodo.23394008",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/23394008/files/Refined_magnetopause_crossings_from_THEMIS_and_Cluster.txt/content",
        ]),
        read: refined_crossings,
        part: "",
    },
    List {
        key: "auroral-beads-ledvina",
        folder: "Literature/Earth",
        name: "Auroral bead events in THEMIS all-sky images, 2007-2016 (Ledvina et al. 2026)",
        about: "216 auroral bead events: at least three quasi-periodic luminosity structures forming along an initially brightening auroral arc, found by eye in the keograms of 17 THEMIS all-sky imager stations, with three neighbouring beads tracked frame by frame at 3 s. Each event runs from the bead onset to the last tracked frame (when the beads form vortices or the arc starts to expand poleward). Attributes, as Data Set S1 of the paper names them: the station; the event type, from the optical classification (Akasofu 1964): substorm (161), pseudobreakup (32) or poleward boundary intensification, PBI (23); whether an auroral streamer reached the arc before onset (present, absent, indeterminate); the propagation direction (eastward 101, westward 65, bidirectional 50); the onset magnetic latitude (AACGM, deg) and MLT (h); SML at onset and its drop to the lowest SML of the next 30 min (nT, from SuperMAG); the IMF Bz minimum over the 60 min before onset (nT) and its source (OMNI, Wind); the duration (s); the growth rates (average of the three beads, brightest and fastest bead, 1/s); the speeds (per bead and of the centroid, km/s); the wavelength and its change (km); and the period (s). For bidirectional events the centroid speed, wavelength and period are not given. The paper is submitted to JGR Space Physics; its DOI will be added to the dataset. Converted once from `data_set_s1.csv` of the authors' Zenodo archive.",
        credit: "Ledvina, Gabrielse, Chen, Derr, Hampton, Nishimura, Davidson, Spanswick and Donovan (2026), Auroral bead events, tracked bead measurements and analysis code for \"A Statistical Comparison of Auroral Beads Associated with Substorm Onsets and Non-Substorm Events\" (v1.0.0), Zenodo, https://doi.org/10.5281/zenodo.23003126, licence CC-BY-4.0 (data; code MIT); paper submitted to JGR Space Physics. THEMIS all-sky imager data; SML from SuperMAG (Gjerloev 2012, https://doi.org/10.1029/2012JA017683), acknowledge the SuperMAG collaborators, https://supermag.jhuapl.edu/info/?page=acknowledgement.",
        url: "https://doi.org/10.5281/zenodo.23003126",
        files: Files::Kept(include_str!("data/ledvina_2026_auroral_beads.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "large-gic-events-mantsala-zhao",
        folder: "Literature/Earth",
        name: "Large geomagnetically induced current events at Mäntsälä, 1999-2017 (Zhao et al. 2026)",
        about: "81 large geomagnetically induced current (GIC) disturbance events measured every 10 s at the Mäntsälä compressor station of the Finnish natural gas pipeline (60.6°N, 25.2°E), selected from the data of 1999 to 2020 (the last one is in 2017). A disturbance event is a continuous period with |GIC| above 3 A, events less than 30 min apart being merged; a large one peaks above 10 A. Each event runs from its start to its end, to 10 s. Attributes: the paper's event number; the peak |GIC| (A); the interplanetary source, ICME, SIR, SIR-ICME (both) or HSS; and the geomagnetic storm it belongs to, with the storm's SymH minimum (nT) and the paper's storm number. 67 of the events fall in 39 intense storms (SymH at or below -100 nT), the other 14 in one weak and 13 moderate storms. Converted once from Table 1 of the paper (titled Table S1 in the file), where \"h\" marks an end on the next day and \"-i\" a storm the same as the row before; both are written out here.",
        credit: "Zhao, Wei, Zuo, Wang, Zou, Yang, Yan, Wang and Chen (2026), Statistical investigation of large geomagnetically induced current disturbance events: relationships with geomagnetic storms and interplanetary sources, Front. Astron. Space Sci. 13, 1795941, https://doi.org/10.3389/fspas.2026.1795941, licence CC-BY-4.0 (Table 1). GIC data of the Mäntsälä compressor station (Pulkkinen et al. 2001; Viljanen et al. 2006).",
        url: "https://doi.org/10.3389/fspas.2026.1795941",
        files: Files::Kept(include_str!("data/zhao_2026_large_gic_events.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "substorm-onset-waves-nishimura",
        folder: "Literature/Earth",
        name: "Substorm auroral onset beads and rays in THEMIS all-sky images, 2006-2015 (Nishimura et al. 2016)",
        about: "112 isolated substorm onsets seen by the THEMIS all-sky imagers, each with optical waves (beads or rays) along the initial brightening arc. A substorm onset is an initial brightening of an arc near the equatorward edge of the oval followed by poleward expansion; an event is kept when there was no substorm activity in the aurora or on the ground for at least 30 min before, AL (or THEMIS AL) dropped by more than 100 nT during the poleward expansion (so pseudo-breakups are out), and the initial brightening was within about 200 km of the imager's zenith (at 110 km). Each event runs from the initial brightening (T1) to the start of the poleward expansion (T2): the wave duration. For four events the poleward expansion left the field of view, so the event is a moment and `poleward_expansion` says so. Attributes: the imager station; `wave_start` (T0), for the six events whose waves formed before the initial brightening; the onset magnetic latitude (deg) and MLT (h); the AL drop delta_al_nt (nT); T2 - T1 and T2 - T0 (s); and the waves' propagation direction, eastward (48), westward (26) or bidirectional (38), as in Table 1 of the paper. The paper says all six early-wave events are eastward; in Data Set S1 one of them (2010-05-07, FSMI) is bidirectional, kept as the data set gives it. The supplement's PDF repeats three rows (2014-09-27 FYKN, 2014-11-21 SNKQ, 2015-03-18 ATHA); they are read once. 16 of these onsets are within 5 min of a bead event at the same station in the Ledvina et al. (2026) list beside it. Converted once from Data Set S1 of the paper.",
        credit: "Nishimura, Yang, Pritchett, Coroniti, Donovan, Lyons, Wolf, Angelopoulos and Mende (2016), Statistical properties of substorm auroral onset beads/rays, JGR Space Physics 121, 8661-8676, https://doi.org/10.1002/2016JA022801, Data Set S1; copyright AGU (no open licence): the event times and values are given here with this citation.",
        url: "https://doi.org/10.1002/2016JA022801",
        files: Files::Kept(include_str!("data/nishimura_2016_substorm_onset_waves.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-bow-shock-crossings-liu",
        folder: "Literature/Earth",
        name: "THEMIS bow shock crossings for foreshock ion statistics, 2016-2019 (Liu et al. 2026)",
        about: "59 crossings of Earth's bow shock by THEMIS A, D and E, 2016-2019, used to study foreshock ions just upstream of the shock against upstream conditions and shock geometry. The crossings come from the event list of Liu, Angelopoulos, Zhang et al. (2024); an event is kept when it holds a single, well-defined crossing and the upstream and downstream intervals show no large-scale changes, so the shock normal (mixed mode) and speed (mass flux) can be found. The paper studies the 90 s upstream of each crossing. Each event is the crossing time, to the minute, as a moment. Attributes: the paper's `event_id` and the `spacecraft` (THEMIS-A 19, THEMIS-D 21, THEMIS-E 19). The paper says Table S1 also gives the derived shock parameters; it gives only the times and probes, so only those are here. A few crossings are seen by two or three probes within minutes (2017-09-08 18:51-18:52 A and E; 2018-08-20 00:26-00:29 A, E and D); each probe's crossing is its own event, as in the table. Converted once from Table S1 of the Supporting Information.",
        credit: "Liu, Liu, Zhang, Angelopoulos and Zhao (2026), Foreshock Ion Properties at Earth's Bow Shock: Dependence on Upstream Conditions and Shock Geometry, JGR Space Physics 131, e2026JA035404, https://doi.org/10.1029/2026JA035404, licence CC-BY-4.0 (Supporting Information S1, Table S1).",
        url: "https://doi.org/10.1029/2026JA035404",
        files: Files::Kept(include_str!("data/liu_2026_themis_bow_shock_crossings.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-magnetopause-kh-kavosi",
        folder: "Literature/Earth",
        name: "THEMIS magnetopause encounters with and without Kelvin-Helmholtz waves, 2007-2013 (Kavosi & Raeder 2015)",
        about: "2097 magnetopause encounters by THEMIS, 2007-2013, picked by eye in the plasma and magnetic field data during the dawn and dusk orbit phases, to find how often Kelvin-Helmholtz waves occur at the magnetopause. Attributes: `wave_kind` is KH when Kelvin-Helmholtz waves were seen (337 events) and MPC for a magnetopause crossing without them (1760), and `probes` lists the THEMIS probes (A to E) that saw the event. The events add up to about 983 hours, close to the paper's ~960 hours of dwell time at the magnetopause. The table gives times to the minute; an end time of 2400 is midnight. The probe column was tidied: spaces removed, letters sorted, one 'A,ED' read as A,D,E and one 'A,E,A' as A,E. Kept as published: two rows are out of date order (2009-05-05 before 2009-05-02, 2012-11-13 before 2012-11-12), and 18 pairs of events on the same day overlap, often an MPC around a KH interval. Converted once from Supplementary Data 1.",
        credit: "Kavosi and Raeder (2015), Ubiquity of Kelvin-Helmholtz waves at Earth's magnetopause, Nature Communications 6, 7019, https://doi.org/10.1038/ncomms8019, licence CC-BY-4.0 (Supplementary Data 1).",
        url: "https://doi.org/10.1038/ncomms8019",
        files: Files::Kept(include_str!("data/kavosi_2015_themis_magnetopause_kh.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "khv-field-aligned-currents-hwang",
        folder: "Literature/Earth",
        name: "Magnetopause Kelvin-Helmholtz vortices with ionospheric field-aligned currents, Cluster and MMS 2001-2017 (Hwang et al. 2022)",
        about: "10 Kelvin-Helmholtz vortex events at the magnetopause flanks, seen by Cluster (2001, 2006) or MMS (2015-2017) while FAST or the ground magnetometer arrays (gMAG) saw the ionospheric response. Each event is a moment, the approximate time the table gives (to the minute, marked ~). Attributes: `flank` is dusk or dawn (5 each); `spacecraft` is Cluster or MMS; `fac_direction` is the sense of the field-aligned current, upward at dusk and downward at dawn, as for region-1 currents; `insitu_j_na_m2` is the range of the vortex-induced current density at the spacecraft (J parallel, or Jz, nA/m2); `fast_j_na_m2` is the current density FAST saw (nA/m2, with the total current in MA), for the Cluster events; `gmag_fac_a` is the field-aligned current from the gMAG spherical elementary currents (A), for the MMS events. Ranges are kept as text. Rows are in the table's order (dusk and dawn side by side), so they are not in date order. Converted once from Table 3.",
        credit: "Hwang, Weygand, Sibeck, Burch, Goldstein, Escoubet, Choi, Dokgo, Giles, Pollock, Gershman, Russell, Strangeway and Torbert (2022), Kelvin-Helmholtz Vortices as an Interplay of Magnetosphere-Ionosphere Coupling, Frontiers in Astronomy and Space Sciences 9, 895514, https://doi.org/10.3389/fspas.2022.895514, licence CC-BY-4.0 (Table 3).",
        url: "https://doi.org/10.3389/fspas.2022.895514",
        files: Files::Kept(include_str!("data/hwang_2022_khv_fac.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-plasma-sheet-jets-richard",
        folder: "Literature/Earth",
        name: "MMS bursty bulk flows in the magnetotail plasma sheet and their dipolarization fronts, 2017-2021 (Richard et al. 2022)",
        about: "3837 bursty bulk flows (fast plasma jets) seen by MMS1 in the magnetotail plasma sheet in its five tail seasons, 2017 to 2021: the authors' whole Zenodo database. Each event is the jet interval, while the earthward or tailward ion velocity stays above 100 km/s; the peak is at least 300 km/s. `in_paper` is yes for the 2394 jets the paper studies, those in the central plasma sheet (mean ion beta above 0.5, |Y GSM| at most 12 Earth radii); they give the paper's counts exactly: 2135 earthward and 259 tailward, 1796 with a peak |Vx| of at least 400 km/s and 1175 of at least 500 km/s. Other attributes: `direction`, earthward or tailward; `solitary_df`, yes for the 250 jets whose front is a solitary dipolarization front (it passes both the Schmid et al. 2011 and Fu et al. 2012 tests), all among the paper's jets, with `df_time` the time of the front; x/y/z_gsm_re, the position (Earth radii, GSM); v_peak_km_s, the peak ion speed, and vx_km_s, its x component; beta_i, the mean ion beta; and the Schmid et al. (2011) quantities at the jet front: delta_bz_nt, theta_max_deg and delta_theta_deg. The paper counts 247 solitary fronts (238 earthward, 9 tailward); the database marks 250 (241 and 9), kept as published. 22 front times lie up to about a minute outside their jet interval, because short jets were padded to 180 s windows. The paper prints its second season as 25 May-28 September 2019; the database has it in 2018. Converted once from the Zenodo database (mms_bbfsdb_2017-2021).",
        credit: "Richard, Khotyaintsev, Graham and Russell (2022), Are Dipolarization Fronts a Typical Feature of Magnetotail Plasma Jets Fronts?, GRL 49, e2022GL101693, https://doi.org/10.1029/2022GL101693; database on Zenodo, https://doi.org/10.5281/zenodo.7009706, licence CC-BY-4.0.",
        url: "https://doi.org/10.1029/2022GL101693",
        files: Files::Kept(include_str!("data/richard_2022_mms_bbf_df.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-dipolarization-fronts-hall-wang",
        folder: "Literature/Earth",
        name: "MMS dipolarization fronts with a weak background By, 2017-2018 (Wang et al. 2022)",
        about: "70 sharp dipolarization fronts seen by MMS in the magnetotail plasma sheet (-25 < X GSM < -10 Earth radii), May 2017 to September 2018, used to study the Hall currents ahead of the front. They were picked by hand from the 215 fronts of Wang et al. (2020), keeping those with a quiet field and a background By below half the Bz jump. Each event is a moment, t0: the minimum of Bz just before its sharp increase, to 0.1 s. Attribute: the paper's `event` number. 35 of these fronts fall inside a jet of the Richard et al. (2022) MMS list. Converted once from Table S1 of the supporting information.",
        credit: "Wang, Huang, Du and Ge (2022), Hall Nature Ahead of Dipolarization Fronts in the Earth's Magnetotail: A Statistical Study for MMS Data, GRL 49, e2021GL097075, https://doi.org/10.1029/2021GL097075, supporting information Table S1; copyright AGU (no open licence): the event times are given here with this citation.",
        url: "https://doi.org/10.1029/2021GL097075",
        files: Files::Kept(include_str!("data/wang_2022_mms_df_hall.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "helios-reconnection-exhausts-tilquin",
        folder: "Literature/Heliosphere",
        name: "Solar wind reconnection exhausts seen by Helios 1 and 2, 1974-1981 (Tilquin et al. 2020)",
        about: "88 reconnection exhausts in the inner heliosphere (about 0.3 to 1 au) in the Helios 1 (42) and Helios 2 (46) data. A machine-learning search proposed the candidates, then each one was checked by hand. Each event is a moment, the time the table gives, to the minute. Attributes: `spacecraft` Helios 1 or Helios 2; `gosling_2006` yes for the 11 exhausts Gosling et al. (2006) had already found (bold in the table). Converted once from Table 1.",
        credit: "Tilquin, Eastwood and Phan (2020), Solar Wind Reconnection Exhausts in the Inner Heliosphere Observed by Helios and Detected via Machine Learning, ApJ 895, 68, https://doi.org/10.3847/1538-4357/ab8812, Table 1; copyright AAS (no open licence): the event times are given here with this citation.",
        url: "https://doi.org/10.3847/1538-4357/ab8812",
        files: Files::Kept(include_str!("data/tilquin_2020_helios_exhausts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cluster-dipolarizations-kozak",
        folder: "Literature/Earth",
        name: "Cluster magnetotail dipolarizations with energetic ions, 2001-2015 (Kozak et al. 2023)",
        about: "11 magnetotail dipolarizations seen by the four Cluster spacecraft, 2001-2015, between -10 and -17 Earth radii (X GSE), used for a superposed epoch study of energetic H+, He+ and CNO+ fluxes (RAPID). Each event is a moment: the start of the first dipolarization front at one spacecraft, so each dipolarization gives four events, one per spacecraft. Attributes: `spacecraft` C1 to C4; `ions_measured`, the ions with flux measurements at that spacecraft for that event (Table S3), or none. From 2013 C1 and C3 have none. Converted once from Supplementary Tables 1 and 3 (both captioned Table S1 in the PDFs).",
        credit: "Kozak, Kronberg, Petrenko, Blöcker, Akhmetshyn, Ballai and Fedun (2023), Turbulent dipolarization regions in the Earth's magnetotail: ion fluxes and magnetic field changes, Frontiers in Astronomy and Space Sciences 10, 1226200, https://doi.org/10.3389/fspas.2023.1226200, licence CC-BY-4.0 (Supplementary Tables 1 and 3).",
        url: "https://doi.org/10.3389/fspas.2023.1226200",
        files: Files::Kept(include_str!("data/kozak_2023_cluster_dipolarizations.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cluster-20140911-injections-kozak",
        folder: "Literature/Earth",
        name: "Cluster dipolarization fronts and particle injections on 11 September 2014 (Kozak et al. 2023)",
        about: "The case study of 11 September 2014, 03:33-04:33 UT: 40 dipolarization fronts, 120 electron injections and 72 proton injections seen by the four Cluster spacecraft. Each event is a moment. Attributes: `spacecraft` C1 to C4; `kind`: dipolarization front, electron injection (a flux rise of more than 1.7 times) or proton injection (a rise of more than 5 times in at least two channels); `energy_kev`, the channel of the injection: 68.1 or 127.5 keV for electrons, 75.3, 92.2 or 159.7 keV for protons. The table lists no proton injections for C1 and C3. The first-front times of Supplementary Table 1 for this day (04:03:13 to 04:03:45) differ by up to 41 s from the nearest front here on C2 to C4, and this table lists fronts from 03:33; both are kept as published. Converted once from Supplementary Table 2 (captioned Table S1 in the PDF), read by column position.",
        credit: "Kozak, Kronberg, Petrenko, Blöcker, Akhmetshyn, Ballai and Fedun (2023), Turbulent dipolarization regions in the Earth's magnetotail: ion fluxes and magnetic field changes, Frontiers in Astronomy and Space Sciences 10, 1226200, https://doi.org/10.3389/fspas.2023.1226200, licence CC-BY-4.0 (Supplementary Table 2).",
        url: "https://doi.org/10.3389/fspas.2023.1226200",
        files: Files::Kept(include_str!(
            "data/kozak_2023_cluster_20140911_injections.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "earth-foreshock-burkholder",
        folder: "Literature/Earth",
        name: "Earth quasi-parallel foreshock events, MMS, 2015-2020 (Burkholder et al. 2025)",
        about: concat!(
            "254 intervals in Earth's quasi-parallel ion foreshock seen by MMS, 2015-2020, used to scale foreshock magnetic fluctuations with the solar wind Alfvén Mach number across four planets. The quasi-parallel bow shock crossings of the Lalti et al. (2022) list were inspected by eye; an event is an interval next to the shock with large-amplitude quasi-periodic magnetic fluctuations, compared with any nearby pristine solar wind. Attributes: the `spacecraft`, the average magnetic field strength b_avg_nt (nT), and the Alfvén Mach number, here found from the position of the bow shock crossing. 188 of these events overlap an interval of the MMS1 ion foreshock list (LPP run of the Olshevsky et al. 2021 classifier). ",
            burkholder_others!()
        ),
        credit: BURKHOLDER,
        url: "https://doi.org/10.3847/1538-4357/ada440",
        files: Files::Kept(include_str!("data/burkholder_2025_foreshock_earth.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mars-foreshock-burkholder",
        folder: "Literature/Mars",
        name: "Mars quasi-parallel foreshock events, MAVEN, 2014-2021 (Burkholder et al. 2025)",
        about: concat!(
            "103 intervals in the quasi-parallel ion foreshock of Mars seen by MAVEN, 2014-2021, used to scale foreshock magnetic fluctuations with the solar wind Alfvén Mach number across four planets. The upstream solar wind regions follow the criterion of Halekas et al. (2017); an event is an interval next to the bow shock with large-amplitude quasi-periodic magnetic fluctuations, compared with any nearby pristine solar wind. Attributes: the `spacecraft`, the average magnetic field strength b_avg_nt (nT), and the Alfvén Mach number. At Mars the paper takes the Mach number from MAVEN's plasma during the event and corrects it with a scaling found with MMS at Earth; the published file has one Mach number per event and does not say whether it is the corrected one. ",
            burkholder_others!()
        ),
        credit: BURKHOLDER,
        url: "https://doi.org/10.3847/1538-4357/ada440",
        files: Files::Kept(include_str!("data/burkholder_2025_foreshock_mars.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "saturn-foreshock-burkholder",
        folder: "Literature/Saturn",
        name: "Saturn quasi-parallel foreshock events, Cassini, 2004-2012 (Burkholder et al. 2025)",
        about: concat!(
            "59 intervals in Saturn's quasi-parallel ion foreshock seen by Cassini, 2004-2012, used to scale foreshock magnetic fluctuations with the solar wind Alfvén Mach number across four planets. The quasi-parallel bow shock crossings of the Delamere et al. (2013) list were inspected by eye; an event is an interval with large-amplitude quasi-periodic magnetic fluctuations, compared with any nearby pristine solar wind. Attributes: the `spacecraft`, the average magnetic field strength b_avg_nt (nT), and the Alfvén Mach number, here found from the position of the bow shock crossing. In the published file every Saturn time repeats its minutes as its seconds (22:26:26, 22:54:54), so the times here are given to the minute. ",
            burkholder_others!()
        ),
        credit: BURKHOLDER,
        url: "https://doi.org/10.3847/1538-4357/ada440",
        files: Files::Kept(include_str!("data/burkholder_2025_foreshock_saturn.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "wind-reconnection-exhausts-mistry",
        folder: "Literature/Heliosphere",
        name: "Solar wind reconnection exhausts, Wind, 1997-2004 (Mistry et al. 2017)",
        about: "188 reconnection exhausts in the solar wind seen by Wind at 1 AU, 1997-2004 (145 of them in 2002), used for a superposed epoch study of their structure. An exhaust is a pair of roughly Alfvénic disturbances at a current sheet: changes in the magnetic field and the ion velocity are correlated on one side and anticorrelated on the other. Each event is the exhaust interval, over which the magnetic field vector varies; the attributes give the inflow intervals before (inflow_1) and after (inflow_2) it, with stable conditions. The intervals are those of Phan et al. (2010), and the events are 188 of its 197, those with no data gap: 50 of the 51 Wind and ACE events of Phan et al. (2009) (the papers do not say which one was left out; likely 2005-01-11, the one ACE did not see) and 147 Wind exhausts of 2002 (Phan et al. 2010 publishes no list of its own). Cross-references: `phan_2009_event` is the event number in the Phan et al. (2009) list beside this one, for 46 exhausts (same day, Wind times within 10 min; 45 are within 2 min, and on 2001-10-02 Phan's Wind time, 14:40:26, is near the end of this exhaust, 14:33:21-14:41:29); `eriksson_start` is the start of the same current sheet in the Wind list of Eriksson et al. (2022), for 5 exhausts of 2004. Gosling's ACE exhaust list (AMDA) is linked through the Phan et al. (2009) list. The table writes some times with 60 seconds (12:50:60) and one as \"+ 1day\"; they are written out. Converted once from Table S1 of the Supporting Information.",
        credit: "Mistry, Eastwood, Phan and Hietala (2017), Statistical properties of solar wind reconnection exhausts, JGR Space Physics 122, 5895-5909, https://doi.org/10.1002/2017JA024032, licence CC-BY-4.0 (Table S1).",
        url: "https://doi.org/10.1002/2017JA024032",
        files: Files::Kept(include_str!("data/mistry_2017_wind_exhausts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "wind-ace-extended-xlines-phan",
        folder: "Literature/Heliosphere",
        name: "Solar wind reconnection exhausts seen by Wind and ACE, 1997-2005 (Phan et al. 2009)",
        about: "51 solar wind current sheets crossed by both Wind and ACE, 1997-2005, with a reconnection exhaust at Wind. In 50 of them ACE saw the exhaust too (not on 2005-01-11), which gives a minimum length of the X-line and a minimum duration of reconnection. Each event is the arrival of the exhaust's leading edge at Wind, a moment. Attributes: the paper's `event` number; ace_time, the arrival at ACE; the Wind-ACE separation dx_re, dy_re, dz_re (Earth radii, GSE); shear_deg, the full rotation of the field across the exhaust; the minimum X-line length (Earth radii) and minimum reconnection duration (min); the ambient solar wind speed (km/s); and the regime: LSW low-speed wind, HCS heliospheric current sheet, ICME inside an interplanetary coronal mass ejection, ICME_BE and ICME_LE its back and leading edges, SIR stream interaction region, \"?\" when not certain, and none for none of these and not a high-speed stream. For 2005-01-11 the table gives the length and duration ACE would have implied; they are left out. `gosling_ace_start` is the start of the same exhaust in Gosling's ACE exhaust list (AMDA, reconnection_exhaust_Gosling), within 5 min: 44 events. 46 of these exhausts are in the Mistry et al. (2017) list beside this one. Converted once from Table S1 of the auxiliary material.",
        credit: "Phan, Gosling and Davis (2009), Prevalence of extended reconnection X-lines in the solar wind at 1 AU, GRL 36, L09108, https://doi.org/10.1029/2009GL037713, auxiliary material Table S1; copyright AGU (no open licence): the event times and values are given here with this citation.",
        url: "https://doi.org/10.1029/2009GL037713",
        files: Files::Kept(include_str!("data/phan_2009_extended_xlines.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "eth-type-iv-fine-structures-bernold",
        folder: "Literature/Sun",
        name: "Fine structures in type IV radio bursts, ETH Zurich 1977-1978 (Bernold 1980)",
        about: "Twenty-nine intervals of fine structure in six type IV solar radio bursts, 24 December 1977 to 13 October 1978, from the ETH Zurich digital spectrometer (100-1000 MHz in 1 MHz steps): the most typical ones, not every one recorded. Each event is a selected period of the digital recording, UT to the second. Attributes from Table I: the characteristic as printed; its class in Table II (variation in time, variation in frequency, combinations, diffuse); the frequency band recorded (MHz) and the sweeps per second; the whole burst's start, end and band from the analog recording; and the paper's figure showing it. Table II defines the characteristics: broad band fluctuations (>100 MHz, fluctuations in flux, not periodic), quasi periodic pulsations (>50 MHz, 0.5 to 5 s, almost sinusoidal modulation), sudden reductions (>50 MHz, high emission interrupted by steep absorptions), spikes (>20 MHz, <1 s, a band of enhanced emission), zebra pattern (2-5 MHz, slowly varying bands of enhanced flux), tadpoles (<5 MHz, <1 s, emission with absorption at higher frequencies and a dot of emission in it), fibres (>50 MHz, about 0.1 s, emission followed by absorption, drifting), rain (<10 MHz, <1/8 s, single drops of emission over the burst), clouds (>10 MHz, >1 s, fuzzy structures) and spots (<10 MHz, about 1 s, short intense emissions). Transcribed from the scan twice, independently, and checked against the times on the figures: every row matches its figure but the last clouds (78/10/13), which Table I starts at 12:54:35 and Figure 29 shows from 12:59:35; the table's time is kept. Converted once from Tables I and II of the paper.",
        credit: "Bernold, T. (1980), A catalogue of fine structures in type IV solar radio bursts, Astronomy and Astrophysics Supplement Series 42, 43-58, https://ui.adsabs.harvard.edu/abs/1980A%26AS...42...43B (Tables I and II); scan © European Southern Observatory, provided by the NASA Astrophysics Data System, no licence stated.",
        url: "https://ui.adsabs.harvard.edu/abs/1980A%26AS...42...43B",
        files: Files::Kept(include_str!("data/bernold_1980_type4_fine_structures.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sdo-cme-directions-direcd",
        folder: "Literature/Sun",
        name: "CME directions from coronal dimmings, Solar Cycle 25 (DIRECD, Jain et al. 2026)",
        about: "Thirty-one coronal mass ejections of Solar Cycle 25 (2021-2026) whose 3D direction the DIRECD method infers from the coronal dimming they leave in SDO/AIA 211 Å images. Each event starts and ends with the dimming's impulsive phase. Attributes join Tables 1 and 3 of the paper by event number: the event number, the heliographic latitude and longitude of the associated flare (deg), the height of the best-fit cone (solar radii), the 3D inclination and its projections onto the meridional and equatorial planes with their errors (deg; positive north and west), whether SDO quick-look data were used, the CME speed (km/s), the angular miss distance between source and deflection plane (deg), and the Dst peak time, observed and predicted Dst (nT). Three events have no speed or Dst. The catalog's 33 earlier events, from Jain et al. (2025), are not in these tables. Converted once from Tables 1 and 3 of the paper.",
        credit: "Jain, Podladchikova, Dissauer, Veronig and Razquin (2026), The DIRECD Coronal Mass Ejection Direction Catalog: Three-dimensional Propagation Inferred from Coronal Dimmings, ApJS 286, 64, https://doi.org/10.3847/1538-4365/ae9d52, licence CC-BY-4.0 (Tables 1 and 3).",
        url: "https://doi.org/10.3847/1538-4365/ae9d52",
        files: Files::Kept(include_str!("data/jain_2026_direcd.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-turbulence-stawarz",
        folder: "Literature/Earth",
        name: "MMS magnetosheath turbulence intervals (Stawarz et al. 2022)",
        about: "Turbulent magnetosheath intervals in MMS burst data, 2015-2019: position (GSE, km), mean flow and fluctuations, field and fluctuations, density, temperatures, betas, the angle between flow and field, the plasma scales (km) and the magnetic correlation length (in ion inertial lengths). Converted once from the paper's supplementary data.",
        credit: "Stawarz et al. (2022), Turbulence-driven magnetic reconnection and the magnetic correlation length: Observations from Magnetospheric Multiscale, Phys. Plasmas 29, 012302, https://doi.org/10.1063/5.0071106, licence CC-BY-4.0 (supplementary material).",
        url: "https://doi.org/10.1063/5.0071106",
        files: Files::Kept(include_str!("data/stawarz_2022_turbulence_intervals.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-turbulence-reconnection-stawarz",
        folder: "Literature/Earth",
        name: "MMS reconnecting current sheets in magnetosheath turbulence (Stawarz et al. 2022)",
        about: "Reconnection events found in the turbulence intervals of the same paper: each event spans the four spacecraft's crossings, with each spacecraft's crossing time, peak current, magnetic shear, thickness (electron inertial lengths), electron and ion outflow jumps (in Alfven speed) and inflow Alfven speed, then the LMN frame (GSE) and the mean ion flow over 10 ion inertial lengths. Converted once from the paper's supplementary data.",
        credit: "Stawarz et al. (2022), Turbulence-driven magnetic reconnection and the magnetic correlation length: Observations from Magnetospheric Multiscale, Phys. Plasmas 29, 012302, https://doi.org/10.1063/5.0071106, licence CC-BY-4.0 (supplementary material).",
        url: "https://doi.org/10.1063/5.0071106",
        files: Files::Kept(include_str!("data/stawarz_2022_reconnection_events.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-bow-shock-current-sheets-gingell",
        folder: "Literature/Earth",
        name: "MMS reconnecting current sheets at the bow shock (Gingell et al. 2020)",
        about: "Reconnecting current sheets in the transition region of Earth's bow shock, seen by MMS: each event is the sheet's time, with its width, current, electron and ion outflows, heating (DT, across the sheet; dT, against the surroundings), the LMN field, inflow and outflow plasma, position (GSE, Earth radii), shock Mach number and angle, and three shock normals. Converted once from the paper's supplementary data set.",
        credit: "Gingell et al. (2020), Statistics of Reconnecting Current Sheets in the Transition Region of Earth's Bow Shock, JGR Space Physics 125, e2019JA027119, https://doi.org/10.1029/2019JA027119, Data Set S1; free to read, copyright AGU (no open licence): the event times and values are given here with this citation.",
        url: "https://doi.org/10.1029/2019JA027119",
        files: Files::Kept(include_str!(
            "data/gingell_2020_reconnecting_current_sheets.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-magnetosheath-wang",
        folder: "Literature/Earth",
        name: "MMS turbulent magnetosheath intervals (Wang et al. 2021)",
        about: "Magnetosheath intervals in MMS burst data, 2016-2017, behind a quasi-perpendicular or a quasi-parallel shock, with the mean ion speed, ion beta and electron density, used for a survey of collisionless dissipation. Converted once from Table 1 of the paper.",
        credit: "Wang et al. (2021), Statistical Survey of Collisionless Dissipation in the Terrestrial Magnetosheath, JGR Space Physics 126, e2020JA029000, https://doi.org/10.1029/2020JA029000, Table 1; free to read, copyright AGU (no open licence): the event times and values are given here with this citation.",
        url: "https://doi.org/10.1029/2020JA029000",
        files: Files::Kept(include_str!("data/wang_2021_magnetosheath_intervals.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sirs-chi",
        folder: "Literature/Heliosphere",
        name: "Stream interaction regions near Earth, 1995-2016 (Chi et al. 2018)",
        about: "Every SIR in Wind and ACE data from 1995 to 2016, extending Jian et al. (2006): start, end and the stream interface (middle), the minimum Dst and its time when the SIR drove a storm, and whether it interacted with an ICME, with the ICME's times. Converted once from the paper's supporting Tables S2 and S3.",
        credit: "Chi et al. (2018), Geoeffectiveness of Stream Interaction Regions From 1995 to 2016, Space Weather 16, 1960-1971, https://doi.org/10.1029/2018SW001894, Tables S2 and S3; free to read, copyright AGU (no open licence): the event times and values are given here with this citation.",
        url: "https://doi.org/10.1029/2018SW001894",
        files: Files::Kept(include_str!("data/chi_2018_sirs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-sitl-selections",
        folder: "Literature/Earth",
        name: "MMS burst segment selections (SITL)",
        about: "The burst data segments the MMS scientists in the loop selected, from 2015: `fom` is the figure of merit, `status` where the segment is, `sitl` who selected it and `discussion` why.",
        credit: "MMS SITL selections from the Berkeley EVA tables (https://research.ssl.berkeley.edu/~moka/eva/); acknowledge the MMS SITL team and the MMS Science Data Center.",
        url: "https://research.ssl.berkeley.edu/~moka/eva/bss_table_full.html",
        files: Files::Remote(&["https://research.ssl.berkeley.edu/~moka/eva/bss/bss_full.csv"]),
        read: sitl_segments,
        part: "",
    },
    List {
        key: "helcats-linkcat",
        folder: "Literature/Heliosphere",
        name: "LINKCAT, CMEs linked to their ICMEs (HELCATS)",
        about: "CMEs tracked by the STEREO heliospheric imagers linked to the ICMEs observed in situ, 2007-2013: each event is the magnetic obstacle, with the CME's launch, its predicted arrival and the flare at its source.",
        credit: "Moestl, Boakes, Isavnin, Kilpua, Mrotzek, Bothmer (2017), HELCATS LINKCAT, figshare, https://doi.org/10.6084/m9.figshare.4588330.v2, licence CC-BY-4.0.",
        url: "https://doi.org/10.6084/m9.figshare.4588330.v2",
        files: Files::Remote(&["https://ndownloader.figshare.com/files/7428409"]),
        read: linkcat,
        part: "",
    },
    List {
        key: "sharp-mms",
        folder: "Literature/Earth",
        name: "Earth bow shock crossings, MMS (SHARP)",
        about: "Crossings of Earth's bow shock by MMS, 2015-2020, with the burst interval that covers each. `direction` is in or out; upstream field, density, temperature and velocity, the shock's normal, θBn and Mach numbers, and the jumps across it, as the SHARP database gives them (fill values left out). GSE.",
        credit: "The shock parameters were obtained from https://sharp.fmi.fi/shock-database/ and developed in the SHARP project, funded by the European Union under grant agreement number 101004131. For MMS, also cite Lalti et al. (2022), JGR, https://doi.org/10.1029/2022JA030454.",
        url: "https://sharp.fmi.fi/shock-database/",
        files: Files::Remote(&[SHARP_FILE]),
        read: sharp_shocks,
        part: "MMS",
    },
    List {
        key: "sharp-cluster",
        folder: "Literature/Earth",
        name: "Earth bow shock crossings, Cluster (SHARP)",
        about: "Crossings of Earth's bow shock by Cluster, 2001-2012. `direction` is in or out; upstream field, density, temperature and velocity, the shock's normal, θBn and Mach numbers, and the jumps across it, as the SHARP database gives them (fill values left out). GSE.",
        credit: "The shock parameters were obtained from https://sharp.fmi.fi/shock-database/ and developed in the SHARP project, funded by the European Union under grant agreement number 101004131.",
        url: "https://sharp.fmi.fi/shock-database/",
        files: Files::Remote(&[SHARP_FILE]),
        read: sharp_shocks,
        part: "CLUSTER",
    },
    List {
        key: "sharp-maven",
        folder: "Literature/Mars",
        name: "Mars bow shock crossings, MAVEN (SHARP)",
        about: "Crossings of the Martian bow shock by MAVEN, 2014-2017. `direction` is in or out; upstream field, density, temperature and velocity, the shock's normal, θBn and Mach numbers, and the jumps across it, as the SHARP database gives them (fill values left out). MSO.",
        credit: "The shock parameters were obtained from https://sharp.fmi.fi/shock-database/ and developed in the SHARP project, funded by the European Union under grant agreement number 101004131.",
        url: "https://sharp.fmi.fi/shock-database/",
        files: Files::Remote(&[SHARP_FILE]),
        read: sharp_shocks,
        part: "MAVEN",
    },
    List {
        key: "sharp-vex",
        folder: "Literature/Venus",
        name: "Venus bow shock crossings, Venus Express (SHARP)",
        about: "Crossings of the Venusian bow shock by Venus Express, 2008-2012. `direction` is in or out; upstream field, density, temperature and velocity, the shock's normal, θBn and Mach numbers, and the jumps across it, as the SHARP database gives them (fill values left out). VSO.",
        credit: "The shock parameters were obtained from https://sharp.fmi.fi/shock-database/ and developed in the SHARP project, funded by the European Union under grant agreement number 101004131.",
        url: "https://sharp.fmi.fi/shock-database/",
        files: Files::Remote(&[SHARP_FILE]),
        read: sharp_shocks,
        part: "VEX",
    },
    List {
        key: "sharp-themis-b",
        folder: "Literature/Heliosphere",
        name: "Interplanetary shocks, THEMIS B (SHARP)",
        about: "Interplanetary shocks seen by THEMIS B (ARTEMIS P1), 2008-2019. `direction` is in or out; upstream field, density, temperature and velocity, the shock's normal, θBn and Mach numbers, and the jumps across it, as the SHARP database gives them (fill values left out).",
        credit: "The shock parameters were obtained from https://sharp.fmi.fi/shock-database/ and developed in the SHARP project, funded by the European Union under grant agreement number 101004131.",
        url: "https://sharp.fmi.fi/shock-database/",
        files: Files::Remote(&[SHARP_FILE]),
        read: sharp_shocks,
        part: "THEMIS B",
    },
    List {
        key: "sharp-themis-c",
        folder: "Literature/Heliosphere",
        name: "Interplanetary shocks, THEMIS C (SHARP)",
        about: "Interplanetary shocks seen by THEMIS C (ARTEMIS P2), 2008-2019. `direction` is in or out; upstream field, density, temperature and velocity, the shock's normal, θBn and Mach numbers, and the jumps across it, as the SHARP database gives them (fill values left out).",
        credit: "The shock parameters were obtained from https://sharp.fmi.fi/shock-database/ and developed in the SHARP project, funded by the European Union under grant agreement number 101004131.",
        url: "https://sharp.fmi.fi/shock-database/",
        files: Files::Remote(&[SHARP_FILE]),
        read: sharp_shocks,
        part: "THEMIS C",
    },
    List {
        key: "ipshocks",
        folder: "Literature/Heliosphere",
        name: "Interplanetary shocks (IPShocks, Helsinki)",
        about: "Fast forward and fast reverse interplanetary shocks seen by some twenty spacecraft from 1975 (Helios, Voyager, Ulysses, Wind, ACE, STEREO, Solar Orbiter…), with the upstream and downstream plasma and field, the shock's normal, speed, θBn and Mach numbers; `spacecraft` names the observer.",
        credit: "This work uses data from the IPShocks database, generated and maintained at the University of Helsinki (Kilpua et al. 2026), Zenodo, https://doi.org/10.5281/zenodo.19730292, licence CC-BY-4.0.",
        url: "https://ipshocks.helsinki.fi/",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/19730292/files/ipshocks_database.csv/content",
        ]),
        read: ipshocks,
        part: "",
    },
    List {
        key: "istp-clouds",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "Interplanetary magnetic clouds (ISTP catalog, Wind and IMP 8)",
        about: "Interplanetary magnetic clouds, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_interplanetary-magnetic-clouds.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-shocks",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "Interplanetary shocks (ISTP catalog, Wind and IMP 8)",
        about: "Interplanetary shocks, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_interplanetary-shocks.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-high-speed-streams",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "High speed streams (ISTP catalog, Wind and IMP 8)",
        about: "High speed streams, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_solar-wind-high-speed-streams.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-low-speed-streams",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "Low speed streams (ISTP catalog, Wind and IMP 8)",
        about: "Low speed streams, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_low-speed-stream-intervals-solar-wind.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-interaction-regions",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "Interaction regions (ISTP catalog, Wind and IMP 8)",
        about: "Interaction regions, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_interactive-regions-SW.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-sector-boundaries",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "Sector boundary crossings (ISTP catalog, Wind and IMP 8)",
        about: "Sector boundary crossings, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_magnetic-field-sector-boundary-crossings.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-bz-north",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "IMF Bz northward (ISTP catalog, Wind and IMP 8)",
        about: "IMF Bz northward, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_intervals-IMF-Bz-northward.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-bz-south",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "IMF Bz southward (ISTP catalog, Wind and IMP 8)",
        about: "IMF Bz southward, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_intervals-IMF-Bz-southward.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-ey-changes",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "Changes of the Ey direction (ISTP catalog, Wind and IMP 8)",
        about: "Changes of the Ey direction, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_changes-direction-Ey-component-electric-field.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "istp-miscellaneous",
        folder: "Literature/Heliosphere/ISTP Solar Wind Catalog",
        name: "Miscellaneous solar wind features (ISTP catalog, Wind and IMP 8)",
        about: "Miscellaneous solar wind features, 1993-2000, from the ISTP Solar Wind Catalog by Berdichevsky and Lepping; `s_c` is W for Wind, 8 for IMP 8.",
        credit: "Lepping and Berdichevsky, ISTP Solar Wind Catalog (spase://NASA/Catalog/ISTP/SWCAT), from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/berdichevsky_miscellaneous-features-solar-wind.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "wind-current-sheet-exhausts",
        folder: "Literature/Heliosphere",
        name: "Reconnection exhausts at solar wind current sheets, Wind (Eriksson et al.)",
        about: "Current sheets with a reconnection exhaust seen by Wind at 1 AU, 2004-2014, with each sheet's LMN frame (unit vectors in GSE).",
        credit: "Eriksson et al. (2022), Characteristics of Multi-Scale Current Sheets in the Solar Wind at 1 AU Associated with Magnetic Reconnection and the Case for a Heliospheric Current Sheet Avalanche, ApJ; list from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/eriksson_wind_current_sheet_exhaust_lmn_v01.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "artemis-magnetopause",
        folder: "Literature/Earth",
        name: "Magnetopause crossings, ARTEMIS P1 (O'Brien)",
        about: "Crossings of Earth's magnetopause by ARTEMIS P1 (THEMIS B), 2011-2017, with its position in GSE.",
        credit: "Connor O'Brien, ARTEMIS Magnetopause Crossing Database, from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/magnetopause_crossings/artemis_connor-obrien/artemis_hpevent_sorted_20110811-20171205_v01.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "magnetopause-wang",
        folder: "Literature/Earth",
        name: "Magnetopause crossings, 23 missions 1966-2008 (Wang et al. 2013)",
        about: "Crossings of Earth's magnetopause by 23 missions from IMP 3 to THEMIS, 1966-2008; `sc_name` is the spacecraft, the position is in GSM.",
        credit: "Wang et al. (2013), JGR Space Physics 118(5), https://doi.org/10.1002/jgra.50226; dataset by Yongli Wang and Connor O'Brien, from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/",
        files: Files::Remote(&[
            "https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/magnetopause_crossings/yongli-wang/wang_hpevent_sorted_19661000-20081000_v01.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "carrington-1859-aurora",
        folder: "Literature/Earth",
        name: "Aurora sightings of the Carrington event, 1859 (Green & Boardsen)",
        about: "Where and when the aurorae of the great storms of late August and early September 1859 were seen, from the historical records; `source` cites the record.",
        credit: "Green & Boardsen (2006), Adv. Space Res., https://doi.org/10.1016/j.asr.2005.08.054; list from the CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/carrington_event_1859_auroral_sightings/",
        files: Files::Remote(&[CARRINGTON_FILE]),
        read: aurora_sightings,
        part: "",
    },
    List {
        key: "helcats-higeocat",
        folder: "Literature/Heliosphere",
        name: "HIGeoCAT, CMEs tracked by the STEREO heliospheric imagers (HELCATS, 2007-2017)",
        about: "CMEs seen by the STEREO-A and -B heliospheric imagers, 2007-2017, at their first sighting in HI1, with the direction, speed and back-projected launch time from three fits (FP, SSE, HM); `quality` good, fair or poor (do not use poor). Version 5, frozen in 2018: the live version has no stable home since the HELCATS site closed.",
        credit: "Barnes et al. (2019), Solar Physics 294, https://doi.org/10.1007/s11207-019-1444-4; HELCATS HIGeoCAT, figshare, https://doi.org/10.6084/m9.figshare.5803176, licence CC-BY-4.0.",
        url: "https://doi.org/10.6084/m9.figshare.5803176",
        files: Files::Remote(&["https://ndownloader.figshare.com/files/10257246"]),
        read: higeocat,
        part: "",
    },
    List {
        key: "cfa-wind",
        folder: "Literature/Heliosphere",
        name: "Interplanetary shocks, Wind (CfA)",
        about: "Interplanetary shocks seen by Wind, 1995-2024: `type` is FF, FR, SF or SR (fast or slow, forward or reverse), the position is Wind's in GSE (Earth radii), and `page` is the shock's analysis at the CfA (asymptotic plasma, normals from eight methods, θBn, speed, Mach numbers).",
        credit: "The Harvard-Smithsonian Center for Astrophysics Interplanetary Shock Database (Wind, ACE, DSCOVR), maintained by M. Stevens, https://lweb.cfa.harvard.edu/shocks/; it states no licence, cite the database.",
        url: "https://lweb.cfa.harvard.edu/shocks/",
        files: Files::Linked {
            index: "https://lweb.cfa.harvard.edu/shocks/wi_data/",
            pattern: "wi_####.html",
        },
        read: cfa_shocks,
        part: "https://lweb.cfa.harvard.edu/shocks/wi_data/",
    },
    List {
        key: "cfa-ace",
        folder: "Literature/Heliosphere",
        name: "Interplanetary shocks, ACE (CfA)",
        about: "Interplanetary shocks seen by ACE, 1998-2014: `type` is FF, FR, SF or SR (fast or slow, forward or reverse), the position is ACE's in GSE (Earth radii), and `page` is the shock's analysis at the CfA (asymptotic plasma, normals from eight methods, θBn, speed, Mach numbers).",
        credit: "The Harvard-Smithsonian Center for Astrophysics Interplanetary Shock Database (Wind, ACE, DSCOVR), maintained by M. Stevens, https://lweb.cfa.harvard.edu/shocks/; it states no licence, cite the database.",
        url: "https://lweb.cfa.harvard.edu/shocks/",
        files: Files::Linked {
            index: "https://lweb.cfa.harvard.edu/shocks/ac_master_data/",
            pattern: "ac_master_####.html",
        },
        read: cfa_shocks,
        part: "https://lweb.cfa.harvard.edu/shocks/ac_master_data/",
    },
    List {
        key: "cfa-dscovr",
        folder: "Literature/Heliosphere",
        name: "Interplanetary shocks, DSCOVR (CfA)",
        about: "Interplanetary shocks seen by DSCOVR, 2016-2017: `type` is FF, FR, SF or SR (fast or slow, forward or reverse), the position is DSCOVR's in GSE (Earth radii), and `page` is the shock's analysis at the CfA (asymptotic plasma, normals from eight methods, θBn, speed, Mach numbers).",
        credit: "The Harvard-Smithsonian Center for Astrophysics Interplanetary Shock Database (Wind, ACE, DSCOVR), maintained by M. Stevens, https://lweb.cfa.harvard.edu/shocks/; it states no licence, cite the database.",
        url: "https://lweb.cfa.harvard.edu/shocks/",
        files: Files::Linked {
            index: "https://lweb.cfa.harvard.edu/shocks/dsc_data/",
            pattern: "dsc_data_####.html",
        },
        read: cfa_shocks,
        part: "https://lweb.cfa.harvard.edu/shocks/dsc_data/",
    },
    List {
        key: "fluxropes-wind",
        folder: "Literature/Heliosphere/Small-scale flux ropes",
        name: "Small-scale flux ropes, Wind (Hu et al.)",
        about: "Small-scale magnetic flux ropes in the solar wind found in Wind data by the Grad-Shafranov based detection of Hu et al., 1996-2016: duration, fit residue, mean and peak field, plasma beta, solar wind speed, proton temperature (MK) and the axis orientation (θ, φ in degrees).",
        credit: "Hu, Zheng, Chen et al. (2018), Automated detection of small-scale magnetic flux ropes in the solar wind: first results from the Wind spacecraft measurements, ApJS 239, 12, https://doi.org/10.3847/1538-4365/aae57d; database at http://fluxrope.info/ (it states no licence).",
        url: "http://fluxrope.info/",
        files: Files::Linked {
            index: "http://fluxrope.info/",
            pattern: "####/year####.html",
        },
        read: flux_ropes,
        part: "",
    },
    List {
        key: "fluxropes-ace",
        folder: "Literature/Heliosphere/Small-scale flux ropes",
        name: "Small-scale flux ropes, ACE (Hu et al.)",
        about: "Small-scale magnetic flux ropes in the solar wind found in ACE data by the Grad-Shafranov based detection of Hu et al., 1998-2018: duration, fit residue, mean and peak field, plasma beta, solar wind speed, proton temperature (MK) and the axis orientation (θ, φ in degrees).",
        credit: "Hu, Zheng, Chen et al. (2018), Automated detection of small-scale magnetic flux ropes in the solar wind: first results from the Wind spacecraft measurements, ApJS 239, 12, https://doi.org/10.3847/1538-4365/aae57d; database at http://fluxrope.info/ (it states no licence).",
        url: "http://fluxrope.info/",
        files: Files::Linked {
            index: "http://fluxrope.info/",
            pattern: "ACE####/year####.html",
        },
        read: flux_ropes,
        part: "",
    },
    List {
        key: "fluxropes-ulysses",
        folder: "Literature/Heliosphere/Small-scale flux ropes",
        name: "Small-scale flux ropes, Ulysses (Hu et al.)",
        about: "Small-scale magnetic flux ropes in the solar wind found in Ulysses data by the Grad-Shafranov based detection of Hu et al., 1991-2009: duration, fit residue, mean and peak field, plasma beta, solar wind speed, proton temperature (MK) and the axis orientation (θ, φ in degrees).",
        credit: "Hu, Zheng, Chen et al. (2018), Automated detection of small-scale magnetic flux ropes in the solar wind: first results from the Wind spacecraft measurements, ApJS 239, 12, https://doi.org/10.3847/1538-4365/aae57d; database at http://fluxrope.info/ (it states no licence).",
        url: "http://fluxrope.info/",
        files: Files::Linked {
            index: "http://fluxrope.info/",
            pattern: "Ulysses####/year####.html",
        },
        read: flux_ropes,
        part: "",
    },
    List {
        key: "fluxropes-psp",
        folder: "Literature/Heliosphere/Small-scale flux ropes",
        name: "Small-scale flux ropes, Parker Solar Probe (Hu et al.)",
        about: "Small-scale magnetic flux ropes in the solar wind found in Parker Solar Probe data by the Grad-Shafranov based detection of Hu et al., from 2018: duration, fit residue, mean and peak field, plasma beta, solar wind speed, proton temperature (MK) and the axis orientation (θ, φ in degrees). Durations are in seconds, `r_au` is the distance to the Sun.",
        credit: "Hu, Zheng, Chen et al. (2018), Automated detection of small-scale magnetic flux ropes in the solar wind: first results from the Wind spacecraft measurements, ApJS 239, 12, https://doi.org/10.3847/1538-4365/aae57d; database at http://fluxrope.info/ (it states no licence).",
        url: "http://fluxrope.info/",
        files: Files::Linked {
            index: "http://fluxrope.info/",
            pattern: "PSP####/year####.html",
        },
        read: flux_ropes,
        part: "",
    },
    List {
        key: "cdaweb-bow-shocks",
        folder: "Literature/Earth",
        name: "Earth bow shock crossings, IMP 8, Geotail, Magion 4, Cluster (CDAWeb)",
        about: "Crossings of Earth's bow shock by IMP 8 (1973-2000), Geotail (1995-1997), Magion 4 (1996-1997) and Cluster (2001-2002), with the spacecraft's position and the upstream solar wind (field, velocity given as its opposite, density, temperature, speeds, Mach numbers, β, pressure, IMF cone and clock angles); IMP 8 adds the downstream density, `shock_strength`, the crossing's `transition` and quality flags.",
        credit: "IMP 8 magnetometer and plasma teams (GSFC: A. Szabo, J. Merka; MIT: J. Richardson, K. Paularena), R. Kessel (NSSDC) for Geotail and Cluster, J. Safrankova and Z. Nemecek for Magion 4; SPDF/GSFC CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/bowshock_crossings/.",
        url: "https://omniweb.gsfc.nasa.gov/ftpbrowser/bowshock.html",
        files: Files::Linked {
            index: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/bowshock_crossings/",
            pattern: "*_####.txt",
        },
        read: bow_shocks,
        part: "",
    },
    List {
        key: "cdaweb-magnetopause-omni",
        folder: "Literature/Earth",
        name: "Earth magnetopause crossings 1963-1994, with OMNI solar wind (CDAWeb)",
        about: "Crossings of Earth's magnetopause by seventeen spacecraft from IMP 1 to Geotail, 1963-1994, each with its position and the solar wind of its hour from OMNI (field, velocity, density, temperature, pressure, Ey, β, Mach numbers, IMF angles) and the Kp, sunspot, Dst and AE indices.",
        credit: "R. Kessel (NASA LWS TR&T) and SPDF/GSFC, CDAWeb event lists, https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/magnetopause_crossings/; solar wind from OMNI.",
        url: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/magnetopause_crossings/",
        files: Files::Linked {
            index: "https://cdaweb.gsfc.nasa.gov/pub/event_lists/other-event-lists/aaa_boundary_crossings/magnetopause_crossings/",
            pattern: "*_####.txt",
        },
        read: omni_magnetopause,
        part: "",
    },
    List {
        key: "stereo-icmes",
        folder: "Literature/Heliosphere/STEREO (Lan Jian)",
        name: "ICMEs at STEREO A and B (Jian)",
        about: "Interplanetary coronal mass ejections seen in situ by STEREO A and B from 2006, compiled by Lan Jian: `stereo` is A or B, the magnetic obstacle's start, hybrid and ambiguous markers, peak total pressure, field and speed with and without the sheath, speed change, Group and magnetic cloud index, and a comment.",
        credit: "Lan K. Jian, STEREO Level 3 event lists, STEREO Science Center, https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/; see Jian et al. (2013, 2018), Solar Physics. Public (NASA Heliophysics data, CC0).",
        url: "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/",
        files: Files::Remote(&[
            "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/LanJian_STEREO_ICME_List.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "stereo-sirs",
        folder: "Literature/Heliosphere/STEREO (Lan Jian)",
        name: "Stream interaction regions at STEREO A and B (Jian)",
        about: "Stream interaction regions seen by STEREO A and B from 2007, compiled by Lan Jian: `stereo` is A or B, the time of the peak total pressure, the peak pressure, field and density, and the lowest and highest speeds; hybrid (with an ICME) and ambiguous markers.",
        credit: "Lan K. Jian, STEREO Level 3 event lists, STEREO Science Center, https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/; see Jian et al. (2013, 2018), Solar Physics. Public (NASA Heliophysics data, CC0).",
        url: "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/",
        files: Files::Remote(&[
            "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/LanJian_STEREO_SIR_List.txt",
        ]),
        read: hpevent,
        part: "SIR_start_time SIR_end_time hybrid_event_marker ambiguous_event_marker STEREO Ptmax_time Ptmax Bmax Npmax Vmin Vmax",
    },
    List {
        key: "stereo-shocks",
        folder: "Literature/Heliosphere/STEREO (Lan Jian)",
        name: "Interplanetary shocks at STEREO A and B (Jian)",
        about: "Shocks seen by STEREO A and B from 2007, compiled by Lan Jian: `stereo` is A or B, the field jump, the shock normal angle, upstream β, magnetosonic Mach number, burst data availability, the driver and a comment (F forward, R reverse).",
        credit: "Lan K. Jian, STEREO Level 3 event lists, STEREO Science Center, https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/; see Jian et al. (2013, 2018), Solar Physics. Public (NASA Heliophysics data, CC0).",
        url: "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/",
        files: Files::Remote(&[
            "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/LanJian_STEREO_Shock_List.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "stereo-seps",
        folder: "Literature/Heliosphere/STEREO (Lan Jian)",
        name: "Solar energetic particle events at STEREO A and B (Jian)",
        about: "SEP events at STEREO A and B from 2006, when 13-100 MeV protons from HET exceed 10 pfu (like NOAA's solar proton events): `stereo` is A or B, the peak flux and the fluence, and a comment.",
        credit: "Lan K. Jian, STEREO Level 3 event lists, STEREO Science Center, https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/; see Jian et al. (2013, 2018), Solar Physics. Public (NASA Heliophysics data, CC0).",
        url: "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/",
        files: Files::Remote(&[
            "https://stereo-ssc.nascom.nasa.gov/pub/ins_data/impact/level3/SEPs_spase_hpevent.txt",
        ]),
        read: hpevent,
        part: "",
    },
    List {
        key: "icme-multicatalog",
        folder: "Literature/Heliosphere",
        name: "ICME multi-catalogue, 0.25-5 AU (Larrodera & Temmer)",
        about: "About 2000 ICMEs from 1975 to 2022 seen by 13 spacecraft, gathered from 12 published catalogues: the event runs from the ICME's start to the end of its magnetic obstacle, `mo_start` is where the obstacle begins (the same as the start when there is no sheath), `source` names the catalogue the dates come from, with the spacecraft's distance (km) and HCI longitude and latitude. Only the dates come from the source catalogues; the file's 150 columns of plasma averages are left out.",
        credit: "Larrodera, C. & Temmer, M., Interplanetary Coronal Mass ejections multi-catalog, e-cienciaDatos, https://doi.org/10.21950/XGUIYX, licence CC-BY-NC-4.0.",
        url: "https://doi.org/10.21950/XGUIYX",
        files: Files::Remote(&["https://edatos.consorciomadrono.es/api/access/datafile/50182"]),
        read: icme_multicatalog,
        part: "",
    },
    List {
        key: "llamaice",
        folder: LLAMAICE_FOLDER,
        name: "Near-Earth CME candidates, ACE and Wind 1995-2006 (LLAMAICE)",
        about: "Every CME candidate the published near-Earth catalogues list from February 1995 to December 2006, as the LLAMAICE team reviewed it, with the team's `comment` starting with its confidence that this is a CME (Y yes, PY probably yes, M maybe, PN probably not, N no). Where the team set boundaries (`bounds_from` LLAMAICE), the event runs from the first to the last of, in time order, `sheath_start`, `front_mixed_start` (a region mixing sheath and ejecta signatures), `ejecta_start`, `ejecta_end` and `back_mixed_end` (a mixed region behind the ejecta). Where it did not, mostly candidates it doubts (`bounds_from` catalogues), the event spans what the catalogues said. `catalogues` names the catalogues that list it, each with its own list here; `interacts_with` is the LLAMAICE CME it interacts with and `hss` the high-speed stream catalogues it matches.",
        credit: LLAMAICE_CREDIT,
        url: "https://osprei.space/llamaice",
        files: Files::Together(&[
            "https://osprei.space/llamadata/LLAMAICE_1.0.csv",
            LLAMAICE_SOURCES,
        ]),
        read: llamaice,
        part: "",
    },
    List {
        key: "llamaice-richardson-cane",
        folder: LLAMAICE_FOLDER,
        name: "Richardson & Cane ICMEs (LLAMAICE)",
        about: "The Richardson & Cane list of near-Earth ICMEs (Richardson & Cane 2010, https://doi.org/10.1007/s11207-010-9568-6), as collated by LLAMAICE for ACE and Wind, February 1995 to December 2006. The event runs from the sheath start (the ejecta start when the catalogue gives no sheath) to the ejecta end; `llamaice_event` is the LLAMAICE CME it was matched to, so the same CME can be compared across catalogues, and `cme_time` the time of the CME at the Sun when the catalogue gives one.",
        credit: LLAMAICE_CREDIT,
        url: "https://osprei.space/llamaice",
        files: Files::Remote(&[LLAMAICE_SOURCES]),
        read: llamaice_source,
        part: "RC",
    },
    List {
        key: "llamaice-jian",
        folder: LLAMAICE_FOLDER,
        name: "Jian ICMEs (LLAMAICE)",
        about: "Lan Jian's list of ICMEs at ACE and Wind (Jian et al. 2006, https://doi.org/10.1007/s11207-006-0133-2), as collated by LLAMAICE for ACE and Wind, February 1995 to December 2006. The event runs from the sheath start (the ejecta start when the catalogue gives no sheath) to the ejecta end; `llamaice_event` is the LLAMAICE CME it was matched to, so the same CME can be compared across catalogues, and `cme_time` the time of the CME at the Sun when the catalogue gives one.",
        credit: LLAMAICE_CREDIT,
        url: "https://osprei.space/llamaice",
        files: Files::Remote(&[LLAMAICE_SOURCES]),
        read: llamaice_source,
        part: "Jian",
    },
    List {
        key: "llamaice-lepping",
        folder: LLAMAICE_FOLDER,
        name: "Lepping magnetic clouds (LLAMAICE)",
        about: "Lepping's list of Wind magnetic clouds (Lepping et al. 2006, https://doi.org/10.5194/angeo-24-215-2006), as collated by LLAMAICE for ACE and Wind, February 1995 to December 2006. The event runs from the sheath start (the ejecta start when the catalogue gives no sheath) to the ejecta end; `llamaice_event` is the LLAMAICE CME it was matched to, so the same CME can be compared across catalogues, and `cme_time` the time of the CME at the Sun when the catalogue gives one.",
        credit: LLAMAICE_CREDIT,
        url: "https://osprei.space/llamaice",
        files: Files::Remote(&[LLAMAICE_SOURCES]),
        read: llamaice_source,
        part: "Lepping",
    },
    List {
        key: "llamaice-wind",
        folder: LLAMAICE_FOLDER,
        name: "Wind ICME catalogue (LLAMAICE)",
        about: "The Wind ICME catalogue (Nieves-Chinchilla et al. 2018, https://doi.org/10.1007/s11207-018-1247-z), as collated by LLAMAICE for ACE and Wind, February 1995 to December 2006. The event runs from the sheath start (the ejecta start when the catalogue gives no sheath) to the ejecta end; `llamaice_event` is the LLAMAICE CME it was matched to, so the same CME can be compared across catalogues, and `cme_time` the time of the CME at the Sun when the catalogue gives one.",
        credit: LLAMAICE_CREDIT,
        url: "https://osprei.space/llamaice",
        files: Files::Remote(&[LLAMAICE_SOURCES]),
        read: llamaice_source,
        part: "Wind",
    },
    List {
        key: "llamaice-cdaw",
        folder: LLAMAICE_FOLDER,
        name: "CDAW flux rope ICMEs (LLAMAICE)",
        about: "The ICMEs of the CDAW flux rope campaign, as collated by LLAMAICE for ACE and Wind, February 1995 to December 2006. The event runs from the sheath start (the ejecta start when the catalogue gives no sheath) to the ejecta end; `llamaice_event` is the LLAMAICE CME it was matched to, so the same CME can be compared across catalogues, and `cme_time` the time of the CME at the Sun when the catalogue gives one.",
        credit: LLAMAICE_CREDIT,
        url: "https://osprei.space/llamaice",
        files: Files::Remote(&[LLAMAICE_SOURCES]),
        read: llamaice_source,
        part: "CDAW",
    },
    List {
        key: "llamaice-dreams",
        folder: LLAMAICE_FOLDER,
        name: "DREAMS ICMEs (LLAMAICE)",
        about: "The ICMEs of the catalogue LLAMAICE calls DREAMS, as collated by LLAMAICE for ACE and Wind, February 1995 to December 2006. The event runs from the sheath start (the ejecta start when the catalogue gives no sheath) to the ejecta end; `llamaice_event` is the LLAMAICE CME it was matched to, so the same CME can be compared across catalogues, and `cme_time` the time of the CME at the Sun when the catalogue gives one.",
        credit: LLAMAICE_CREDIT,
        url: "https://osprei.space/llamaice",
        files: Files::Remote(&[LLAMAICE_SOURCES]),
        read: llamaice_source,
        part: "DREAMS",
    },
    List {
        key: "intense-storms-ji",
        folder: "Literature/Earth",
        name: "Intense geomagnetic storms 1998-2006 (Ji et al. 2012)",
        about: "The 63 storms with Dst at or below -100 nT from 1998 to 2006 used to compare Dst forecast models: `dst_min_nt` is the storm's lowest Dst and `structure` the interplanetary driver (sMC magnetic cloud, SH sheath, nonMC ICME without a cloud, CIR).",
        credit: "Ji, E.-Y., Moon, Y.-J., Gopalswamy, N. & Lee, D.-H. (2012), J. Geophys. Res. 117(A3), https://doi.org/10.1029/2011JA016872 (table sent by Vincent Génot).",
        url: "https://doi.org/10.1029/2011JA016872",
        files: Files::Kept(include_str!("data/ji_2012_intense_storms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "solo-mirror-mode-storms",
        folder: "Literature/Heliosphere",
        name: "Mirror mode storms at Solar Orbiter (Dimmock et al. 2022)",
        about: "25 trains of mirror mode structures Solar Orbiter saw from April 2020 to August 2021, each at the time it starts: `mm_type` 1 for short bursts of peaks or dips, 2 for extended trains of magnetic holes; the ion speed, density, temperature, anisotropy and beta are means over the event with their standard deviations, `structure` is where it sat (SW-CS solar wind current sheet, SBC sector boundary crossing, SIR), `pas_quality` the PAS quality factor (lower is better).",
        credit: "Dimmock, A. P. et al. (2022), J. Geophys. Res. 127, e2022JA030754, https://doi.org/10.1029/2022JA030754, licence CC-BY-4.0 (Table 1).",
        url: "https://doi.org/10.1029/2022JA030754",
        files: Files::Kept(include_str!("data/dimmock_2022_mirror_mode_storms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-hcs-crossings",
        folder: "Literature/Heliosphere/PSP heliospheric current sheet (Fargette)",
        name: "Heliospheric current sheet crossings by PSP below 50 Rs (Fargette et al. 2026)",
        about: "The 39 full crossings of the heliospheric current sheet by Parker Solar Probe in encounters 6 to 21 while below 50 solar radii: `jet` is the reconnection outflow seen (outward or inward), `side_jet` marks a smaller jet also seen at a B_R reversal beside the crossing.",
        credit: "Fargette et al. (2026), ApJ 997, 174, https://doi.org/10.3847/1538-4357/ae2601, licence CC-BY-4.0. (Table 1)",
        url: "https://doi.org/10.3847/1538-4357/ae2601",
        files: Files::Kept(include_str!("data/fargette_2026_hcs_crossings.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-hcs-partial-crossings",
        folder: "Literature/Heliosphere/PSP heliospheric current sheet (Fargette)",
        name: "Partial heliospheric current sheet crossings by PSP (Fargette et al. 2026)",
        about: "29 partial crossings of the heliospheric current sheet by Parker Solar Probe in encounters 6 to 21 while below 50 solar radii.",
        credit: "Fargette et al. (2026), ApJ 997, 174, https://doi.org/10.3847/1538-4357/ae2601, licence CC-BY-4.0. (Table 2)",
        url: "https://doi.org/10.3847/1538-4357/ae2601",
        files: Files::Kept(include_str!("data/fargette_2026_hcs_partial_crossings.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-hcs-side-jets",
        folder: "Literature/Heliosphere/PSP heliospheric current sheet (Fargette)",
        name: "Small ion jets beside heliospheric current sheet crossings (Fargette et al. 2026)",
        about: "4 small ion jets Parker Solar Probe saw at B_R reversals on the side of a heliospheric current sheet crossing; `jet` is outward or inward.",
        credit: "Fargette et al. (2026), ApJ 997, 174, https://doi.org/10.3847/1538-4357/ae2601, licence CC-BY-4.0. (Table 3)",
        url: "https://doi.org/10.3847/1538-4357/ae2601",
        files: Files::Kept(include_str!("data/fargette_2026_hcs_side_jets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "solo-reconnection-exhausts",
        folder: "Literature/Heliosphere",
        name: "Reconnection exhausts in the solar wind, Solar Orbiter 2020 (Fargette et al. 2023)",
        about: "146 magnetic reconnection exhausts (jets) Solar Orbiter saw between 0.6 and 0.8 AU from 14 July to 13 August 2020, from PAS and MAG, with start and end times refined by eye: `number` is the row in the paper's Table D.1, `found_by` says whether the automated detection found it or only visual inspection did (13 exhausts; the table's note says nine, the text and the bold rows say 13).",
        credit: "Fargette, N., Lavraud, B., Rouillard, A. P. et al. (2023), Clustering of magnetic reconnection exhausts in the solar wind: An automated detection study, A&A 674, A98, https://doi.org/10.1051/0004-6361/202346043, licence CC-BY-4.0 (Table D.1).",
        url: "https://doi.org/10.1051/0004-6361/202346043",
        files: Files::Kept(include_str!("data/fargette_2023_reconnection_exhausts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cassini-long-standing-reconnection",
        folder: "Literature/Saturn",
        name: "Long-standing small-scale reconnection at Saturn, Cassini (Guo et al. 2019)",
        about: "17 intervals in which Cassini met several small-scale magnetic reconnection sites in a row in Saturn's magnetodisk, 2005-2010. The paper gives the start to the hour and the duration to about an hour: the stop is the start plus that duration. `reconnection_sites` is how many sites were met, `separation_*_h` the mean, shortest and longest time between them, then the local time (hours) and distance to Saturn (Rs) at start and end, whether accelerated particles were seen, and the `sector` the paper files it under (noon, dusk, night, dawn, or periodical for the ones that repeat).",
        credit: "Guo, R. L., Yao, Z. H., Sergis, N. et al. (2019), Long-standing Small-scale Reconnection Processes at Saturn Revealed by Cassini, ApJL 884, L14, https://doi.org/10.3847/2041-8213/ab4429, licence CC-BY-3.0 (Table 1).",
        url: "https://doi.org/10.3847/2041-8213/ab4429",
        files: Files::Kept(include_str!("data/guo_2019_saturn_reconnection.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "image-substorm-onsets-frey",
        folder: "Literature/Earth",
        name: "Substorm onsets seen by IMAGE-FUV, 2000-2002 (Frey et al. 2004)",
        about: "Northern auroral substorm onsets picked in IMAGE-FUV images, May 2000 to December 2002: the imager used (WIC, or S13 for SI-13), the brightest pixel of the onset surge (image pixel and raw counts), IMAGE's geocentric distance, and the onset's geographic and geomagnetic position and magnetic local time. Converted once from the paper's supplementary table.",
        credit: "Frey, Mende, Angelopoulos & Donovan (2004), Substorm onset observations by IMAGE-FUV, JGR 109, A10304, https://doi.org/10.1029/2004JA010607, supplementary table 1; copyright AGU (no open licence): the onset times and positions are given here with this citation.",
        url: "https://doi.org/10.1029/2004JA010607",
        files: Files::Kept(include_str!("data/frey_2004_image_substorm_onsets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "venus-bow-shock-persson",
        folder: "Literature/Venus",
        name: "Venus bow shock crossings, Venus Express (Persson et al. 2023)",
        about: "Bow shock crossings of Venus by Venus Express, 2006-2014, picked by hand in ASPERA-4 and MAG data: orbit, inbound or outbound, and position in VSO (Venus radii). Converted once from the Zenodo file.",
        credit: "Persson, Bergman, Signoles, Wolff, Martinez, Lindwall & Futaana (2023), Venusian bow shock crossings manually identified from measurements by the ASPERA-4 and MAG instruments onboard Venus Express, Zenodo, https://doi.org/10.5281/zenodo.7679678, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.7679678",
        files: Files::Kept(include_str!("data/persson_2023_venus_bow_shock.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "venus-ion-composition-boundary-persson",
        folder: "Literature/Venus",
        name: "Venus ion composition boundary crossings, Venus Express (Persson et al. 2023)",
        about: "Crossings of the ion composition boundary of Venus (the induced magnetosphere's inner edge) by Venus Express, 2006-2014, picked by hand in ASPERA-4 and MAG data: orbit, inbound or outbound, and position in VSO (Venus radii). Converted once from the Zenodo file.",
        credit: "Persson, Bergman, Signoles, Wolff, Martinez, Lindwall & Futaana (2023), Venusian bow shock crossings manually identified from measurements by the ASPERA-4 and MAG instruments onboard Venus Express, Zenodo, https://doi.org/10.5281/zenodo.7679678, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.7679678",
        files: Files::Kept(include_str!(
            "data/persson_2023_venus_ion_composition_boundary.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mars-bow-shock-simon-wedlund",
        folder: "Literature/Mars",
        name: "Mars bow shock crossings, MAVEN, predicted (Simon Wedlund et al. 2022)",
        about: "Predicted, not picked by hand: bow shock crossings of Mars by MAVEN, 2014-2024, from a 3D shock model corrected on the magnetic field (predictor-corrector). The authors advise using them as a first indicator of the shock, with caution. `direction` inbound is from the solar wind into the sheath; position in MSO (Mars radii), solar zenith angle, shock angle and solar longitude Ls. Converted once from the Zenodo file.",
        credit: "Simon Wedlund, Volwerk, Beth, Mazelle, Möstl, Halekas, Gruesbeck & Rojas-Castillo (2025), Predicted times, spatial coordinates of bow shock crossings and shock geometry at Mars from the NASA/MAVEN mission, Zenodo, https://doi.org/10.5281/zenodo.15056494, licence CC-BY-4.0; method in Simon Wedlund et al. (2022), JGR Space Physics 127, https://doi.org/10.1029/2021JA029942.",
        url: "https://doi.org/10.5281/zenodo.15056494",
        files: Files::Kept(include_str!("data/simon_wedlund_2022_mars_bow_shock.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-magnetosheath-koller",
        folder: "Literature/Earth/THEMIS magnetosheath and jets (Koller)",
        name: "THEMIS subsolar magnetosheath intervals, 2008-2023 (Koller et al. 2025)",
        about: "Intervals when one of the five THEMIS probes was in the subsolar magnetosheath, 2008-2023, from ESA and FGM data at spin resolution (3 s), selected as in Plaschke et al. (2013). The jet lists of this folder are found inside these intervals. Converted once from the Zenodo file.",
        credit: KOLLER,
        url: "https://doi.org/10.5281/zenodo.13843752",
        files: Files::Kept(include_str!("data/koller_2025_themis_magnetosheath.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-jets-plaschke",
        folder: "Literature/Earth/THEMIS magnetosheath and jets (Koller)",
        name: "THEMIS magnetosheath jets, Plaschke criterion, 2008-2023 (Koller et al. 2025)",
        about: "High-speed jets over 10 s in the THEMIS subsolar magnetosheath intervals, 2008-2023, by the Plaschke et al. (2013) criterion (anti-sunward dynamic pressure against the solar wind's). `inner_time` is a third time the file gives between start and end without naming it. Converted once from the Zenodo file.",
        credit: KOLLER,
        url: "https://doi.org/10.5281/zenodo.13843752",
        files: Files::Kept(include_str!("data/koller_2025_themis_jets_plaschke.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-jets-archer",
        folder: "Literature/Earth/THEMIS magnetosheath and jets (Koller)",
        name: "THEMIS magnetosheath jets, Archer criterion, 2008-2023 (Koller et al. 2025)",
        about: "High-speed jets over 10 s in the THEMIS subsolar magnetosheath intervals, 2008-2023, by the Archer et al. (2013) criterion (dynamic pressure against its 20-minute running mean). `inner_time` is a third time the file gives between start and end without naming it. Converted once from the Zenodo file.",
        credit: KOLLER,
        url: "https://doi.org/10.5281/zenodo.13843752",
        files: Files::Kept(include_str!("data/koller_2025_themis_jets_archer.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-jets-koller",
        folder: "Literature/Earth/THEMIS magnetosheath and jets (Koller)",
        name: "THEMIS magnetosheath jets, Koller criterion, 2008-2023 (Koller et al. 2025)",
        about: "High-speed jets over 10 s in the THEMIS subsolar magnetosheath intervals, 2008-2023, by the Koller et al. (2022) criterion; not used in the 2025 paper. `inner_time` is a third time the file gives between start and end without naming it. Converted once from the Zenodo file.",
        credit: KOLLER,
        url: "https://doi.org/10.5281/zenodo.13843752",
        files: Files::Kept(include_str!("data/koller_2025_themis_jets_koller.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "omni-sir-hss-koller",
        folder: "Literature/Heliosphere",
        name: "Stream interaction regions and high-speed streams at L1, 1995-2023 (Koller et al. 2025)",
        about: "SIRs with their high-speed streams in OMNI data, 1995-2023: from the start of the pressure rise to the end of the fast stream, with the time of peak speed and the list each event comes from (Grandin et al. 2019, then the authors). Limited by OMNI coverage; the authors do not claim completeness. Converted once from the Zenodo file.",
        credit: KOLLER,
        url: "https://doi.org/10.5281/zenodo.13843752",
        files: Files::Kept(include_str!("data/koller_2025_omni_sir_hss.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-switchbacks-martinovic",
        folder: "Literature/Heliosphere",
        name: "Switchbacks at Parker Solar Probe, encounters 1 and 2 (Martinović et al. 2021)",
        about: "1,074 switchbacks picked by eye in Parker Solar Probe encounters 1 and 2: the event is the switchback itself (stable reversed field); `sampled_from` and `sampled_to` bound the quiet and transition regions sampled around it. `quality` runs 0-5; under 2 the authors deem the event unreliable. Converted once from the Zenodo HDF5 file.",
        credit: "Martinović, Klein, Huang, Chandran, Kasper, Lichko, Bowen, Chen, Matteini, Stevens, Case & Bale (2021), Parker Solar Probe E1,2 Switchback Database, Zenodo, https://doi.org/10.5281/zenodo.4579821, licence CC-BY-4.0; see Martinović et al. (2021), ApJ 912, https://doi.org/10.3847/1538-4357/abebe5.",
        url: "https://doi.org/10.5281/zenodo.4579821",
        files: Files::Kept(include_str!("data/martinovic_2021_psp_switchbacks.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sep-30mev-papaioannou",
        folder: "Literature/Heliosphere",
        name: "SEP events above 30 MeV, 1956-2023 (Papaioannou)",
        about: "Solar energetic particle events with protons above 30 MeV, 1956-2023, by day, with their omnidirectional fluence; `source` says which compilation an event comes from. The authors made no cross-calibration between sources. Each event is its whole day. Converted once from the Zenodo sheet.",
        credit: "Papaioannou (2025), A catalog of E>30 MeV Solar Energetic Particle (SEP) events from 1956 to 2023, Zenodo, https://doi.org/10.5281/zenodo.15083732, licence CC-BY-4.0; compiled from Shea & Smart (1990), GSEP (Rotti et al. 2022) and Papaioannou et al. (2023).",
        url: "https://doi.org/10.5281/zenodo.15083732",
        files: Files::Kept(include_str!("data/papaioannou_2025_sep_30mev.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "gsep-rotti",
        folder: "Literature/Heliosphere",
        name: "GOES solar energetic particle events, 1986-2017 (GSEP, Rotti et al. 2022)",
        about: "Proton events in GOES data, 1986-2017, over the time slice the authors analysed, with the flare (class, position, region) and CME they associate, peak fluxes and fluences above 10 to 100 MeV, and `above_swpc_threshold` (1 for the 244 events over NOAA's 10 pfu at 10 MeV). Converted once from the Dataverse table (version 5).",
        credit: "Rotti, Aydin, Georgoulis & Martens (2022), Integrated Geostationary Solar Energetic Particle Events Catalog: GSEP, ApJS, https://doi.org/10.3847/1538-4365/ac87ac; data at Harvard Dataverse, https://doi.org/10.7910/DVN/DZYLHK, licence CC0-1.0.",
        url: "https://doi.org/10.7910/DVN/DZYLHK",
        files: Files::Kept(include_str!("data/rotti_2022_gsep.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mercury-icmes-winslow",
        folder: "Literature/Mercury",
        name: "ICMEs at Mercury, MESSENGER (Winslow et al. 2015)",
        about: "ICMEs seen by MESSENGER in orbit around Mercury, 2011-2014: from the shock (or the ejecta when no shock) to the ICME's end, with the ejecta start, the CME launch and coronal speed (`source_uncertain` when the authors marked the source with a question mark), transit speeds, Mercury's distance and field strengths. Converted once from the SPDF spreadsheet.",
        credit: "Winslow et al. (2015), Interplanetary coronal mass ejections from MESSENGER orbital observations at Mercury, JGR Space Physics 120, https://doi.org/10.1002/2015JA021200; spreadsheet at NASA SPDF, https://spdf.gsfc.nasa.gov/pub/data/messenger/ICME_Catalog_at_Mercury.xls (NASA data, no licence stated).",
        url: "https://doi.org/10.1002/2015JA021200",
        files: Files::Kept(include_str!("data/winslow_2015_mercury_icmes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "rbspb-emic-inglis",
        folder: "Literature/Earth",
        name: "EMIC waves, Van Allen Probe B, 2013-2019 (Inglis et al. 2024)",
        about: "Electromagnetic ion cyclotron waves detected automatically in Van Allen Probe B magnetometer data, 2013 to July 2019: band (H+, He+, O+), mean frequency, L and MLT at start and end. Times are the file's UT columns: its unix columns run 5 h ahead of them. Converted once from the Zenodo file.",
        credit: "Inglis, Murphy & Halford (2024), A database of detected EMIC wave activity using Van Allen Probe B magnetometer data, Zenodo, https://doi.org/10.5281/zenodo.12548567, licence CC-BY-4.0; see Inglis et al. (2024), JGR Space Physics, https://doi.org/10.1029/2024JA032666.",
        url: "https://doi.org/10.5281/zenodo.12548567",
        files: Files::Kept(include_str!("data/inglis_2024_rbspb_emic.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "rbsp-emic-remya",
        folder: "Literature/Earth",
        name: "EMIC waves, Van Allen Probes A and B, 2012-2019 (Remya et al. 2023)",
        about: "Electromagnetic ion cyclotron waves found by an automated algorithm (after Bortnik et al. 2007) in Van Allen Probes A and B data, September 2012 to October 2019: probe, band(s), mean field, frequency range, wave power, mean L, MLT and MLAT, and mean AE and Sym-H. Converted once from the Zenodo file.",
        credit: "Remya (2024), EMIC Wave Event List from Van Allen Probes, Zenodo, https://doi.org/10.5281/zenodo.14195258, licence CC-BY-4.0 (the author asks users to get in touch); see Remya et al. (2023), JGR Space Physics 128, https://doi.org/10.1029/2023JA031712.",
        url: "https://doi.org/10.5281/zenodo.14195258",
        files: Files::Kept(include_str!("data/remya_2024_rbsp_emic.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "van-allen-probes-era-storms-remya",
        folder: "Literature/Earth",
        name: "Geomagnetic storms, September 2012 to July 2019 (Remya et al. 2023)",
        about: "The 144 geomagnetic storms of the Van Allen Probes era that Remya et al. (2023) used to sort EMIC waves by storm phase, found in Sym-H with the algorithm of Murphy et al. (2018). Each event is a moment: the time of the storm's Sym-H minimum, to the minute (the first is on 1 October 2012, the last on 14 May 2019). `sym_h_min_nt` is that minimum (nT), from -50 to -234 nT; 26 storms reach -100 nT or below. The file gives no onset or end of the storms. The EMIC waves of the same paper are the list beside this one. Converted once from Dataset S1 on Zenodo.",
        credit: "Remya, Halford, Sibeck, Murphy and Fok (2023), List of geomagnetic storms for the period September 2012 - July, 2019, Zenodo, https://doi.org/10.5281/zenodo.8137913, licence CC-BY-4.0; see Remya et al. (2023), Understanding Quiet and Storm Time EMIC Waves - Van Allen Probes Results, JGR Space Physics 128, e2023JA031712, https://doi.org/10.1029/2023JA031712; storm algorithm of Murphy et al. (2018), Geophys. Res. Lett. 45, https://doi.org/10.1002/2017GL076674.",
        url: "https://doi.org/10.5281/zenodo.8137913",
        files: Files::Kept(include_str!("data/remya_2023_storms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swarm-a-emic-waves",
        folder: "Literature/Earth/EMIC waves seen by Swarm (Swarm-EMIC)",
        name: "EMIC waves, Swarm A, 2014-2024 (Swarm-EMIC, Pakhotin et al.)",
        about: swarm_emic_about!("A", "2014 to 2024", "69,931", "82%"),
        credit: SWARM_EMIC,
        url: "https://doi.org/10.5281/zenodo.19133914",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2014SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2015SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2016SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2017SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2018SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2019SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2020SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2021SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2022SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2023SwA.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2024SwA.txt/content",
        ]),
        read: swarm_emic,
        part: "",
    },
    List {
        key: "swarm-b-emic-waves",
        folder: "Literature/Earth/EMIC waves seen by Swarm (Swarm-EMIC)",
        name: "EMIC waves, Swarm B, 2015-2021 (Swarm-EMIC, Pakhotin et al.)",
        about: swarm_emic_about!("B", "2015 to 2021", "53,337", "75%"),
        credit: SWARM_EMIC,
        url: "https://doi.org/10.5281/zenodo.19133914",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2015SwB.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2016SwB.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2017SwB.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2018SwB.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2019SwB.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2020SwB.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2021SwB.txt/content",
        ]),
        read: swarm_emic,
        part: "",
    },
    List {
        key: "swarm-c-emic-waves",
        folder: "Literature/Earth/EMIC waves seen by Swarm (Swarm-EMIC)",
        name: "EMIC waves, Swarm C, 2014-2024 (Swarm-EMIC, Pakhotin et al.)",
        about: swarm_emic_about!("C", "2014 to 2024", "73,163", "82%"),
        credit: SWARM_EMIC,
        url: "https://doi.org/10.5281/zenodo.19133914",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2014SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2015SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2016SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2017SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2018SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2019SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2020SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2021SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2022SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2023SwC.txt/content",
            "https://zenodo.org/api/records/19133914/files/EMICdatabaseEB2024SwC.txt/content",
        ]),
        read: swarm_emic,
        part: "",
    },
    List {
        key: "storm-emic-goes-whitney-aegerter",
        folder: "Literature/Earth/Storm-time EMIC waves, four missions (Whitney Aegerter and Blum)",
        name: "Storm-time EMIC waves, GOES-15, 2015-2019 (Whitney Aegerter and Blum, under review)",
        about: storm_emic_about!(
            "2,521",
            "GOES-15",
            "The file gives the GOES-15 positions divided by an Earth radius once more (about 0.001 for 6.6 Earth radii); here they are multiplied back by 6371 km. "
        ),
        credit: STORM_EMIC,
        url: "https://doi.org/10.5281/zenodo.24181300",
        files: Files::Kept(include_str!("data/whitney_aegerter_2026_emic_goes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "storm-emic-mms-whitney-aegerter",
        folder: "Literature/Earth/Storm-time EMIC waves, four missions (Whitney Aegerter and Blum)",
        name: "Storm-time EMIC waves, MMS, 2015-2019 (Whitney Aegerter and Blum, under review)",
        about: storm_emic_about!("6,032", "MMS 1 to 4", ""),
        credit: STORM_EMIC,
        url: "https://doi.org/10.5281/zenodo.24181300",
        files: Files::Kept(include_str!("data/whitney_aegerter_2026_emic_mms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "storm-emic-rbsp-whitney-aegerter",
        folder: "Literature/Earth/Storm-time EMIC waves, four missions (Whitney Aegerter and Blum)",
        name: "Storm-time EMIC waves, Van Allen Probes, 2015-2019 (Whitney Aegerter and Blum, under review)",
        about: storm_emic_about!("883", "Van Allen Probes A and B", ""),
        credit: STORM_EMIC,
        url: "https://doi.org/10.5281/zenodo.24181300",
        files: Files::Kept(include_str!("data/whitney_aegerter_2026_emic_rbsp.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "storm-emic-themis-whitney-aegerter",
        folder: "Literature/Earth/Storm-time EMIC waves, four missions (Whitney Aegerter and Blum)",
        name: "Storm-time EMIC waves, THEMIS, 2015-2019 (Whitney Aegerter and Blum, under review)",
        about: storm_emic_about!("3,085", "THEMIS A, D and E", ""),
        credit: STORM_EMIC,
        url: "https://doi.org/10.5281/zenodo.24181300",
        files: Files::Kept(include_str!("data/whitney_aegerter_2026_emic_themis.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "rbsp-emic-harmonics-gu",
        folder: "Literature/Earth",
        name: "EMIC waves of the Van Allen Probes, with their harmonics, 2012-2019 (Chen et al. 2019; Gu et al. 2025)",
        about: "The 1,561 EMIC wave events of the Van Allen Probes survey of Chen, Zhu and Zhang (2019), September 2012 to October 2019, with the harmonic types that Gu et al. (2025) gave 202 of them. Each event runs from the start to the end the survey gives. `probe` is RBSP-A or RBSP-B; `event_number` is the event's row in the survey, the number the paper's event plots carry. `harmonics` is set on the events Gu et al. picked (a strong, narrow-band fundamental mode lasting at least 5 min): fundamental only (72), ES harmonics (77), EM harmonics (45), or ES and EM harmonics (8). The paper counts those 8 both as ES (85 in all) and as EM (53 in all). A wave has a harmonic when the power at the second harmonic is at least a tenth of the fundamental's. The paper says it used 2012 to 2019, but its typed events stop at event 932, on 26 January 2017. The survey's fourth column (mostly a running number of a probe's events in a day) is left out. Converted once from version 13858410 of the Zenodo dataset, the version the paper cites: its survey file and its three typed lists, matched to survey rows through the event numbers of the plot listings in version 13351233.",
        credit: "Gu, S. (2024), Observational Properties of Harmonic EMIC waves: Statistical Study, Zenodo, https://doi.org/10.5281/zenodo.13858410, licence CC-BY-4.0; Gu, Liu, Chen, Usanova, Gu and Xia (2025), Observational Properties of Harmonic EMIC Waves: Statistical Study, GRL 52, e2025GL115485, https://doi.org/10.1029/2025GL115485, licence CC-BY-4.0; survey of Chen, Zhu and Zhang (2019), Wavenumber analysis of EMIC waves, GRL 46, 5689-5697, https://doi.org/10.1029/2019GL082686.",
        url: "https://doi.org/10.5281/zenodo.13858410",
        files: Files::Kept(include_str!("data/chen_2019_gu_2025_rbsp_emic.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-magnetosheath-jets-raptis",
        folder: "Literature/Earth",
        name: "MMS magnetosheath jets by class, 2015-2019 (Raptis et al. 2020)",
        about: "1,282 magnetosheath jets seen by MMS1 from September 2015 to March 2019: the final cases of the four classes of Raptis et al. (2020), as counted in their Table 3. Each event is a moment: the time of the jet's maximum dynamic pressure, to the second. `class` is quasi-parallel (860), found downstream of the quasi-parallel bow shock; quasi-perpendicular (211), downstream of the quasi-perpendicular shock; boundary (154), at the boundary between the two; or encapsulated (57), plasma like a quasi-parallel jet's inside quasi-perpendicular surroundings. The other jets of the paper's 8,499 are not in the file: the unclassified ones, those close to the bow shock or the magnetopause, those in data gaps, and the class members left out of the final cases. The Zenodo title says 5/2015 - 6/2019; the jets run from 7 September 2015 to 26 March 2019. Converted once from the Zenodo file.",
        credit: "Raptis, Karlsson, Plaschke, Kullen and Lindqvist (2020), Magnetosheath Jets MMS (5/2015 - 6/2019), Zenodo, https://doi.org/10.5281/zenodo.3739553, licence CC-BY-4.0; see Raptis et al. (2020), Classifying Magnetosheath Jets Using MMS: Statistical Properties, JGR Space Physics 125, e2019JA027754, https://doi.org/10.1029/2019JA027754.",
        url: "https://doi.org/10.5281/zenodo.3739553",
        files: Files::Kept(include_str!("data/raptis_2020_mms_jets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cluster-mms-magnetosheath-munteanu",
        folder: "Literature/Earth",
        name: "Magnetosheath crossings seen by both Cluster 4 and MMS 4, 2017-2021 (Munteanu et al. 2024)",
        about: "The 117 times when Cluster 4 and MMS 4 were both in the magnetosheath, January to April of 2017 to 2021: the TWISTER catalogue. Each crossing was found in the missions' quicklook plots and checked in magnetic field data; an interval runs about an hour beyond each boundary crossing, to the hour, and the two must share at least an hour. Each event is that shared time, from the later start to the earlier end. Attributes: `event`, the catalogue's name (201701ev01 to 202104ev05), and `event_number`; c4_start/c4_end and m4_start/m4_end, each spacecraft's own interval; the bow shock geometry seen by each spacecraft, quasi-perpendicular or quasi-parallel, from a minimum variance analysis of the crossing (`c4_bow_shock_mvab`, `m4_bow_shock_mvab`; missing when no clear crossing was seen, 17 MMS events of 2017) and from a model over the whole interval (`c4_bow_shock_model`, `m4_bow_shock_model`; mixed when neither dominates); each spacecraft's GSE position at the start and end of its interval (Earth radii), and the distance between them at the start, middle and end (separation_re_*). The counts match the paper's Tables 1 and 2. Converted once from the catalogue's three spreadsheets on Zenodo.",
        credit: "Munteanu and Teodorescu (2024), TWISTER_Catalogue_20240305, Zenodo, https://doi.org/10.5281/zenodo.10782134, licence CC-BY-4.0; see Munteanu, Teodorescu, Echim, Dumitru, Voitcu, Teodorescu and Negrea (2024), A Database for Simultaneous Observations of the Earth's Magnetosheath by Cluster and MMS Between 2017 and 2021, Earth and Space Science 11, e2024EA003638, https://doi.org/10.1029/2024EA003638.",
        url: "https://doi.org/10.5281/zenodo.10782134",
        files: Files::Kept(include_str!(
            "data/munteanu_2024_cluster_mms_magnetosheath.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "cluster-magnetosheath-poppelwerth",
        folder: CLUSTER_JETS_FOLDER,
        name: "Cluster subsolar magnetosheath intervals, 2001-2017 (Pöppelwerth et al. 2024)",
        about: "The 2,233 intervals (780 hours) when Cluster 1 or 3 was in the subsolar magnetosheath: 7 to 18 Earth radii from the Earth, inside a 30-degree cone around the Sun direction, with an ion density above twice the solar wind's (OMNI) and more 1 keV than 10 keV ions, which keeps the magnetosphere out (as in Plaschke et al. 2013). The jet lists of this folder are found inside these intervals. The search covered 2000 to 2023; the intervals run from 4 February 2001 to 8 March 2017. Attributes: `interval_number`, the file's row; `spacecraft`, C1 or C3; and `quality_flag`, the lowest CIS-HIA quality flag in the interval (no flag after 2014). Read on each run from the authors' OSF project.",
        credit: CLUSTER_JETS,
        url: "https://osf.io/xvdy6",
        files: Files::Remote(&[
            "https://files.de-1.osf.io/v1/resources/xvdy6/providers/osfstorage/659bcd13f8bd910a6be4a6ab",
        ]),
        read: cluster_magnetosheath,
        part: "",
    },
    List {
        key: "cluster-jets-plaschke",
        folder: CLUSTER_JETS_FOLDER,
        name: "Cluster magnetosheath jets, Plaschke criterion, 2001-2017 (Pöppelwerth et al. 2024)",
        about: "The 1,408 jets that Cluster saw in its subsolar magnetosheath intervals by the Plaschke et al. (2013) criterion: the dynamic pressure along GSE X rises above half the solar wind's, and the jet lasts while it stays above a quarter of it; the ion velocity along X stays negative through the jet. The search covered 2000 to 2023; the jets run from 4 February 2001 to 8 March 2017. Each event runs from the jet's start to its end. Attributes: `jet_number`, the file's row; `spacecraft`, C1 or C3 (only they carried a working CIS-HIA ion instrument); `max_ratio_time`, the time of the jet's largest dynamic pressure ratio; and `quality_flag`, the lowest CIS-HIA quality flag in the jet (see the Cluster Science Archive's documentation; no flag after 2014). Like the intervals, a jet must last longer than the mean proton cyclotron period, and the minute before and after it must be in the magnetosheath. Read on each run from the authors' OSF project.",
        credit: CLUSTER_JETS,
        url: "https://osf.io/xvdy6",
        files: Files::Remote(&[
            "https://files.de-1.osf.io/v1/resources/xvdy6/providers/osfstorage/659bcd112763ef0a817f41bf",
        ]),
        read: cluster_jets,
        part: "",
    },
    List {
        key: "cluster-jets-archer",
        folder: CLUSTER_JETS_FOLDER,
        name: "Cluster magnetosheath jets, Archer criterion, 2001-2015 (Pöppelwerth et al. 2024)",
        about: "The 2,771 jets that Cluster saw in its subsolar magnetosheath intervals by the Archer and Horbury (2013) criterion: the dynamic pressure rises above twice its 20-minute average. The search covered 2000 to 2023; the jets run from 4 February 2001 to 3 February 2015. Each event runs from the jet's start to its end. Attributes: `jet_number`, the file's row; `spacecraft`, C1 or C3 (only they carried a working CIS-HIA ion instrument); `max_ratio_time`, the time of the jet's largest dynamic pressure ratio; and `quality_flag`, the lowest CIS-HIA quality flag in the jet (see the Cluster Science Archive's documentation; no flag after 2014). Like the intervals, a jet must last longer than the mean proton cyclotron period, and the minute before and after it must be in the magnetosheath. Read on each run from the authors' OSF project.",
        credit: CLUSTER_JETS,
        url: "https://osf.io/xvdy6",
        files: Files::Remote(&[
            "https://files.de-1.osf.io/v1/resources/xvdy6/providers/osfstorage/659bcd0e523af909e10b425f",
        ]),
        read: cluster_jets,
        part: "",
    },
    List {
        key: "cluster-jets-koller",
        folder: CLUSTER_JETS_FOLDER,
        name: "Cluster magnetosheath jets, Koller criterion, 2003-2015 (Pöppelwerth et al. 2024)",
        about: "The 864 jets that Cluster saw in its subsolar magnetosheath intervals by the Koller et al. (2022) criterion: the dynamic pressure along GSE X rises above three times its 20-minute average, and the jet lasts while it stays above twice that average; the ion velocity along X stays negative through the jet. The search covered 2000 to 2023; the jets run from 22 March 2003 to 3 February 2015. Each event runs from the jet's start to its end. Attributes: `jet_number`, the file's row; `spacecraft`, C1 or C3 (only they carried a working CIS-HIA ion instrument); `max_ratio_time`, the time of the jet's largest dynamic pressure ratio; and `quality_flag`, the lowest CIS-HIA quality flag in the jet (see the Cluster Science Archive's documentation; no flag after 2014). Like the intervals, a jet must last longer than the mean proton cyclotron period, and the minute before and after it must be in the magnetosheath. Read on each run from the authors' OSF project.",
        credit: CLUSTER_JETS,
        url: "https://osf.io/xvdy6",
        files: Files::Remote(&[
            "https://files.de-1.osf.io/v1/resources/xvdy6/providers/osfstorage/659bcd0f31cc240a18ae5982",
        ]),
        read: cluster_jets,
        part: "",
    },
    List {
        key: "maven-magnetosheath-jets-du",
        folder: "Literature/Mars",
        name: "MAVEN magnetosheath jets, 2014-2025 (Du 2026)",
        about: "91,965 magnetosheath jets of Mars seen by MAVEN from 10 October 2014 to 5 December 2025: 25,222 on the dayside and 66,743 on the nightside. A jet is a rise of the SWIA ion dynamic pressure (SWIA in magnetosheath mode) above twice its running mean over 601 s, between the nominal bow shock of Ramstad et al. (2017) and 1,000 km above the surface; peaks in the same rise are one jet, and every SWIA sample in it must pass the quality checks. Each event runs from the jet's start to its end, the outer edges of its peaks' half-excess boundaries; jets do not cross UTC midnight. Attributes: `event_id` (day and number in the day); `peak_time`, the peak with the largest ratio, not always the highest pressure; peak_npa and background_npa, the dynamic pressure and its running mean there (nPa), and their `ratio`; mso_x/y/z_rm, MAVEN's MSO position at the peak, in Mars radii (3,389.5 km); `side`, dayside when x >= 0; `distance_rm`, the distance from Mars' centre on the dayside or from the x axis on the nightside; and, for the 11,681 jets after January 2024 only, member_peak_count and the three quality checks (legacy_pass, native_pass, event_pass), blank in the earlier export rather than failed. Coverage is not continuous: 189 of the 4,023 days asked had no usable data and March-April 2022 was not processed, so a day without a jet is not a day without jets. The README also lists a combined table, coverage tables and a manifest; the archive holds only the monthly files. No paper is published with the database yet. Read on each run from the Zenodo archive.",
        credit: "Du, K. (2026), Occurrence of Martian Magnetosheath Jets and Their Dependence on Upstream Solar-Wind Conditions (MAVEN magnetosheath jet database), Zenodo, https://doi.org/10.5281/zenodo.23453254, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.23453254",
        files: Files::Zipped {
            url: "https://zenodo.org/api/records/23453254/files/MAVEN_jet_database_20141001_20251205.zip/content",
            pattern: "MAVEN_jet_database_*/monthly/jets_######.csv",
        },
        read: maven_jets,
        part: "",
    },
    List {
        key: "hildcaas-hajra",
        folder: "Literature/Earth",
        name: "HILDCAA events, 1975-2017 (Hajra et al. 2013, 2021)",
        about: "The 145 High-Intensity Long-Duration Continuous AE Activity (HILDCAA) events from January 1975 to August 2017: Hajra et al. (2013) found 133 up to 2011 and Hajra et al. (2021) added those up to 2017. By the definition of Tsurutani and Gonzalez (1987), a HILDCAA has the AE index peaking above 1000 nT, lasts at least 2 days with AE never below 200 nT for more than 2 hours at a time, and happens outside the main phase of a magnetic storm. Each event runs from its start to its end, to the minute (2 to 12.4 days, about 3 on average). The file gives only the times: no peak AE, no mean AE and no solar wind driver. Licence CC BY-SA 4.0: adaptations must keep the same licence. Converted once from the authors' spreadsheet at the Astromaterials Data Archive (IEDA), whose links are signed and expire.",
        credit: "Hajra, Franco, Echer and Bolzan (2021), Geomagnetic storms and HILDCAA database, Version 1.0, Astromaterials Data Archive (IEDA), https://doi.org/10.26022/IEDA/111826, licence CC-BY-SA-4.0; see Hajra, Franco, Echer and Bolzan (2021), Long-Term Variations of the Geomagnetic Activity: A Comparison Between the Strong and Weak Solar Activity Cycles and Implications for the Space Climate, JGR Space Physics 126, e2020JA028695, https://doi.org/10.1029/2020JA028695, and Hajra, Echer, Tsurutani and Gonzalez (2013), Solar cycle dependence of High-Intensity Long-Duration Continuous AE Activity (HILDCAA) events, relativistic electron predictors?, JGR Space Physics 118, 5626-5638, https://doi.org/10.1002/jgra.50530; definition of Tsurutani and Gonzalez (1987), Planet. Space Sci. 35, 405-412, https://doi.org/10.1016/0032-0633(87)90097-3.",
        url: "https://doi.org/10.26022/IEDA/111826",
        files: Files::Kept(include_str!("data/hajra_2021_hildcaas.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "geomagnetic-storms-hajra",
        folder: "Literature/Earth",
        name: "Geomagnetic storms from Dst, 1957-2019 (Hajra et al. 2021)",
        about: "The 1,522 geomagnetic storms from January 1957 to September 2019 in the storm list of Hajra et al. (2021): every peak of the Dst index at or below -50 nT. `dst_peak_nt` is the peak (405 storms reach -100 nT or below, 38 reach -250 nT or below; the lowest is -589 nT, 14 March 1989). The spreadsheet gives the peak in two ways. Up to 1963 it gives only the day: those 237 events run over that whole UTC day, and `peak_known_to` is day; 1 April 1960 holds two storms, and the row for 8 April 1959 is repeated, kept once here. From 1964 it gives a decimal year, kept as `decimal_year`; it is (day of year + hour / 24) / (days in year + 1), and the event is that Dst hour (`peak_known_to` is hour). That reading was checked against Kyoto's hourly Dst: up to November 2014 the listed peak is Kyoto's value at that hour for all but one storm; from December 2014 the listed values differ by a few nT from Kyoto's current ones, which were revised after the list was made. The same deposit holds the HILDCAA list. Licence CC BY-SA 4.0: adaptations must keep the same licence. Converted once from the authors' spreadsheet at the Astromaterials Data Archive (IEDA), whose links are signed and expire.",
        credit: "Hajra, Franco, Echer and Bolzan (2021), Geomagnetic storms and HILDCAA database, Version 1.0, Astromaterials Data Archive (IEDA), https://doi.org/10.26022/IEDA/111826, licence CC-BY-SA-4.0; see Hajra, Franco, Echer and Bolzan (2021), Long-Term Variations of the Geomagnetic Activity: A Comparison Between the Strong and Weak Solar Activity Cycles and Implications for the Space Climate, JGR Space Physics 126, e2020JA028695, https://doi.org/10.1029/2020JA028695.",
        url: "https://doi.org/10.26022/IEDA/111826",
        files: Files::Kept(include_str!("data/hajra_2021_storms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cassini-magnetopause-seo",
        folder: "Literature/Saturn",
        name: "Saturn magnetopause crossings with their duration, Cassini, 2004-2016 (Seo 2026)",
        about: "652 crossings of Saturn's magnetopause by Cassini, 28 June 2004 to 29 August 2016: 332 inbound, from the magnetosheath into the magnetosphere, and 320 outbound. Each event runs from the time Cassini entered the magnetopause to the time it left it, 91 s to 5.9 min. Attributes: `direction`, inbound or outbound, and `thickness_km`, the duration times 100 km/s, the boundary speed of Masters et al. (2011). On 23 February 2005 an outbound crossing starts 9 s before the inbound one before it ends, as listed. The list goes with the manuscript \"Effects of Magnetopause Boundary Conditions on Energetic Particle Loss from Saturn's Magnetosphere\" by Jiwoo Seo, not published yet. Converted once from the Zenodo text file.",
        credit: "Seo (2026), Saturn Magnetopause Crossing Event List, Zenodo, https://doi.org/10.5281/zenodo.23862653, licence CC-BY-4.0; the boundary speed is from Masters et al. (2011), as the file's header cites it.",
        url: "https://doi.org/10.5281/zenodo.23862653",
        files: Files::Kept(include_str!("data/seo_2026_cassini_magnetopause.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "pc5-wave-storms-ojuva",
        folder: "Literature/Earth",
        name: "Pc5 ULF wave storms on the dayside, 1996-2023 (Ojuva 2026)",
        about: "813 wave storms from January 1996 to December 2023: periods of continuous, elevated Pc5 ULF wave activity in near-Earth space, from solar cycles 23 and 24 and the start of cycle 25. `class` is moderate (704) or intense (109). The definition, as the deposit gives it: wave activity is the horizontal (H) component of the ground-based Pc5 ULF index of Lipsanen et al. (2025), from magnetic latitudes 60-70, over magnetic local times 6-18 (the dayside). The thresholds come from the distribution of that index in solar cycle 23: moderate is its 80th percentile (20.5 nT²) and intense its 95th (111.5 nT²); cycle 24 is left out of the thresholds because it was much weaker and would have let many weak events in. When the index stays above the moderate threshold for at least 4 hours, the interval is a storm; points above that threshold less than 1 hour away from the storm extend it; when the index stays above the intense threshold for at least 4 hours, the storm is intense. Each event runs from the storm's start to its end, to the minute (4.2 hours to 10.1 days). The deposit has three files, all storms, only moderate and only intense; the first is exactly the other two together. No paper is published with the list yet. Converted once from the Zenodo files.",
        credit: "Ojuva (2026), Pc5 wave storms, Zenodo, https://doi.org/10.5281/zenodo.23916708, licence CC-BY-4.0; index of Lipsanen, Turc, Hoilijoki, Oliveira, Dahani, Tao, Kalliokoski, Ojuva and Kilpua (2025), Local Time Dependence of High-Latitude Pc5 Wave Activity Driven by Interplanetary Shocks and Foreshock Transients, Using a New ULF Index, JGR Space Physics 130, e2025JA034378, https://doi.org/10.1029/2025JA034378.",
        url: "https://doi.org/10.5281/zenodo.23916708",
        files: Files::Kept(include_str!("data/ojuva_2026_pc5_wave_storms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "juno-magnetosheath-wang",
        folder: "Literature/Jupiter",
        name: "Jupiter magnetosheath intervals, Juno, 2016-2025 (Wang et al. 2026)",
        about: "The 443 magnetosheath intervals of the Juno JADE-I magnetosheath dataset, 24 June 2016 to 8 October 2025: Juno's arrival at Jupiter to the end of the first extended mission, in the equatorial dawn sector and the mid- to high-latitude dusk sector. Each event runs from the segment's start to its end, as the list gives them (234 days in all). `segment` is the list's number, the one the dataset's per-segment files of proton moments use. The deposit says the intervals are longer than 1 hour; one, segment 150 on 21 July 2023, lasts 52 minutes. The deposit asks users to cite it and its paper and to thank the Juno JADE team; the paper, Plasma Parameters in Jupiter's Magnetosheath From Nine Years of Juno Observations, is not published yet. Converted once from list_magnetosheath_segments_v2.csv on Zenodo.",
        credit: "Wang, Bagenal, Wilson, Ebert, Valek, Allegrini and Szalay (2026), Plasma Parameters in Jupiter's Magnetosheath From Nine Years of Juno Observations (dataset, v2), Zenodo, https://doi.org/10.5281/zenodo.22758116, licence CC-BY-4.0; acknowledge the Juno JADE team.",
        url: "https://doi.org/10.5281/zenodo.22758116",
        files: Files::Kept(include_str!("data/wang_2026_juno_magnetosheath.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-linear-khi-radhakrishnan",
        folder: RADHAKRISHNAN_FOLDER,
        name: "Linear Kelvin-Helmholtz instability events at the magnetopause, MMS, 2015-2020 (Radhakrishnan et al. 2024)",
        about: "The 20 linear Kelvin-Helmholtz instability events of Table 1, October 2015 to June 2020: magnetopause crossings with KHI signatures in MMS plasma and field data that pass the Chandrasekhar instability criterion, with a quasi-constant IMF. Linear is the paper's class for waves that have not rolled up into vortices. The authors warn that the selection may be biased and is not meant to give KHI occurrence rates. Each event runs over the table's time range, to the minute. Attributes: `event_number` in the table; `phase_velocity_km_s`; `dominant_period_s`, the average dominant period; `wavelength_re`; and x/y/z_gse_re, the position in Earth radii. The positions are those of the corrected version of 20 November 2025. Event 17's y is printed \"22, 43\"; it is read as 22.43 (the next event, 20 minutes later, is at 22.49). Converted once from the article.",
        credit: RADHAKRISHNAN,
        url: "https://doi.org/10.1029/2024JA032869",
        files: Files::Kept(include_str!("data/radhakrishnan_2024_linear_khi.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-nonlinear-khi-radhakrishnan",
        folder: RADHAKRISHNAN_FOLDER,
        name: "Non-linear Kelvin-Helmholtz instability events at the magnetopause, MMS, 2015-2020 (Radhakrishnan et al. 2024)",
        about: "The 23 non-linear Kelvin-Helmholtz instability events of Table 2, December 2015 to June 2020: magnetopause crossings with KHI signatures in MMS plasma and field data that pass the Chandrasekhar instability criterion, with a quasi-constant IMF, in the paper's class of waves rolled up into vortices, where it looks for mixed magnetosheath and magnetospheric plasma. The authors warn that the selection may be biased and is not meant to give KHI occurrence rates. Each event runs over the table's time range, to the minute. Attributes: `event_number` in the table; `phase_velocity_km_s`; `dominant_period_s`, the average dominant period; `wavelength_re`; and x/y/z_gse_re, the position in Earth radii. The positions are those of the corrected version of 20 November 2025. On 2 October 2019 the non-linear event 14 (16:35-16:55) sits between the linear events 17 and 18 and is given event 18's position. Converted once from the article.",
        credit: RADHAKRISHNAN,
        url: "https://doi.org/10.1029/2024JA032869",
        files: Files::Kept(include_str!("data/radhakrishnan_2024_nonlinear_khi.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "messenger-llbl-wang",
        folder: "Literature/Mercury",
        name: "Low-latitude boundary layer intervals at Mercury, MESSENGER, 2011-2015 (Wang et al. 2026)",
        about: "The low-latitude boundary layer (LLBL) intervals of Mercury's magnetosphere that Wang et al. (2026) found in MESSENGER MAG and FIPS data over the whole orbital mission, 22 April 2011 to 29 April 2015: 202 LLBL crossings out of 5,009 low-latitude magnetopause crossings. The Zenodo file has 202 rows, one of them twice (6 February 2012, 07:18-07:20), so 201 events here. Each event runs from the LLBL's start to its end, to the minute (1 to 22 minutes). `population` is the proton population type the paper gives from the energy spectra: single-population (35, magnetosheath-like, mostly near noon), double-population (19, a magnetosheath and a magnetospheric component, noon to dusk), energy-shifted (37, a smooth rise from magnetosheath to magnetospheric energies, on the far dawnside) or undetermined (110). `type` is the file's code, 0 to 3. The file does not name the codes: 0 and 2 follow from the paper's shares (54% undetermined, 10% double); 1 and 3 have the same share (18%) and were told apart by local time, from MESSENGER's orbit: code 3 is on the dawnside (36 of 37 before 10 MLT), code 1 near noon. Converted once from the Zenodo spreadsheet.",
        credit: "Wang, Hadid, Aizawa and Sahraoui (2025), Mercury's low-latitude boundary layer: MESSENGER LLBL interval dataset, Zenodo, https://doi.org/10.5281/zenodo.17957319, licence CC-BY-4.0; see Wang, Hadid, Aizawa, Sahraoui, Raines and Lavraud (2026), Mercury's Low-Latitude Boundary Layer: Identification of Distinct Proton Populations Using MESSENGER Spacecraft Data, JGR Planets 131, e2025JE009617, https://doi.org/10.1029/2025JE009617.",
        url: "https://doi.org/10.5281/zenodo.17957319",
        files: Files::Kept(include_str!("data/wang_2025_messenger_llbl.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "extreme-gic-vykhodnoy-belakhovsky",
        folder: BELAKHOVSKY_FOLDER,
        name: "Extreme geomagnetically induced currents at Vykhodnoy, Kola Peninsula, 2012-2022 (Belakhovsky et al. 2026)",
        about: "The 92 extreme GIC bursts recorded in the power line at the auroral Vykhodnoy (VKH) sub-station, Murmansk region, from March 2012 to November 2022: the current exceeded 20 A (the largest is 71.5 A, 2 September 2016). Each event is the moment of the burst's maximum, to the minute. Attributes: `event_number` in the table; `gic_a`, the signed amplitude (A); `duration_min`, how long the current stays above 5 A around the maximum; `db_dt_nt_per_min`; `symh_nt` at the burst and `symh_storm_min_nt`, the storm's lowest SYM-H; `bz_nt`, the IMF Bz; `storm_type`, the solar wind driver from the catalogue of Yermolaev et al. (2023) (CME with its sheath SH, magnetic cloud MC or ejecta EJ, fast wind, CIR, or No below the -40 nT storm threshold); `ae_nt`; `ie_nt` and `ie_max_nt`, the IMAGE electrojet index at the burst and its maximum; and `disturbance`, the local geomagnetic disturbance (WAEJ or EAEJ, the westward or eastward auroral electrojet, saw for a sawtooth event, rec for a substorm recovery, SC or SI, Pc5 or Pi3 pulsations). When several bursts come within a few hours, only the strongest is listed. The GIC recordings themselves are open only to EURISGIC members. Converted once from the paper's Supporting Information S1 (decimal commas read as points). Events 18 and 19 carry a star in the table that it does not explain; `starred` is yes for them.",
        credit: BELAKHOVSKY,
        url: "https://doi.org/10.1029/2025SW004575",
        files: Files::Kept(include_str!("data/belakhovsky_2026_extreme_gic_vkh.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "extreme-gic-kondopoga-belakhovsky",
        folder: BELAKHOVSKY_FOLDER,
        name: "Extreme geomagnetically induced currents at Kondopoga, Karelia, 2012-2022 (Belakhovsky et al. 2026)",
        about: "The 32 extreme GIC bursts recorded in the power line at the subauroral Kondopoga (KND) sub-station, Karelia, from February 2012 to April 2022: the current exceeded 5 A (the largest is 27.49 A, 7 October 2015). Each event is the moment of the burst's maximum, to the minute. Attributes: `event_number` in the table; `gic_a`, the signed amplitude (A); `duration_min`, how long the current stays above 1 A around the maximum; `db_dt_nt_per_min`; `symh_nt` at the burst and `symh_storm_min_nt`, the storm's lowest SYM-H; `bz_nt`, the IMF Bz; `storm_type`, the solar wind driver from the catalogue of Yermolaev et al. (2023) (CME with its sheath SH, magnetic cloud MC or ejecta EJ, fast wind, CIR, or No below the -40 nT storm threshold); `ae_nt`; `ie_nt` and `ie_max_nt`, the IMAGE electrojet index at the burst and its maximum; and `disturbance`, the local geomagnetic disturbance (WAEJ or EAEJ, the westward or eastward auroral electrojet, saw for a sawtooth event, rec for a substorm recovery, SC or SI, Pc5 or Pi3 pulsations). When several bursts come within a few hours, only the strongest is listed. The GIC recordings themselves are open only to EURISGIC members. Converted once from the paper's Supporting Information S1 (decimal commas read as points).",
        credit: BELAKHOVSKY,
        url: "https://doi.org/10.1029/2025SW004575",
        files: Files::Kept(include_str!("data/belakhovsky_2026_extreme_gic_knd.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "saturn-patchy-aurora-guo",
        folder: "Literature/Saturn",
        name: "Patchy or bead-like aurora events at Saturn, Cassini, 2008-2017 (Guo et al. 2021)",
        about: "The 6 events of Table 1: days when Cassini UVIS saw rotating multiple auroral patches (RMAPs), patchy or bead-like aurora, in Saturn's ionosphere, and what Cassini saw at the same time further out. The table gives only the day (year and day of year), so each event covers that whole UTC day; for 15 July 2008, the paper's main case, the UVIS sequence lasts about 6 hours and the field-aligned currents are crossed between 07:00 and 10:00 UT. The table's three regions are attributes: in the ionosphere, the RMAPs themselves (every event); in the mid-latitude magnetosphere, within one period before and after the RMAPs, `separated_hiss` (separated hiss, as in the paper's Figure 1g; every event) and `non_dispersive_energetic_electrons` (yes or no); at the equator, `rotating_ena_patch`, a rotating patch in INCA energetic neutral atom images (yes, or no data for 18 August 2016). `day_of_year` is the table's date. Converted once from the article.",
        credit: "Guo, Yao, Dunn, Palmaerts, Sergis, Grodent, Badman, Ye, Pu, Mitchell, Zhang, Achilleos, Coates, Wei, Waite, Krupp and Dougherty (2021), A Rotating Azimuthally Distributed Auroral Current System on Saturn Revealed by the Cassini Spacecraft, ApJL 919, L25, https://doi.org/10.3847/2041-8213/ac26b5, Table 1; copyright AAS (no open licence): the event days and values are given here with this citation.",
        url: "https://doi.org/10.3847/2041-8213/ac26b5",
        files: Files::Kept(include_str!("data/guo_2021_saturn_rmaps.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "largest-soft-x-ray-flares-wikipedia",
        folder: WIKIPEDIA_SOLAR_STORMS_FOLDER,
        name: "Largest soft X-ray solar flares since 1996 (Wikipedia, List of solar storms)",
        about: "The 10 largest solar flares by GOES soft X-ray peak flux since June 1996, the start of solar cycle 23, from the table of the Wikipedia article \"List of solar storms\", revision 1390421296 (9 December 2026). Each event runs from the flare's start to its end, to the minute (UTC). Attributes: `rank` in the table, `sxr_class` as printed (the largest is >X28+, 4 November 2003), `peak_time`, `solar_cycle`, `active_region` (NOAA number) and `notes`; `references` are the two sources the article gives for the table (SpaceWeatherLive's top 50 and spaceweather.com's top flares). The article's other lists are left out: its storms that reached Earth mostly have only a month (\"Mar 1582\"), and its proxy events, from radionuclides in tree rings and ice cores, are years, most of them BCE. Converted once from that revision; later edits of the article are not followed.",
        credit: WIKIPEDIA_SOLAR_STORMS,
        url: "https://en.wikipedia.org/w/index.php?title=List_of_solar_storms&oldid=1390421296",
        files: Files::Kept(include_str!("data/wikipedia_largest_flares.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cmes-missing-earth-wikipedia",
        folder: WIKIPEDIA_SOLAR_STORMS_FOLDER,
        name: "Large CMEs that missed Earth, 2012-2025 (Wikipedia, List of solar storms)",
        about: "The 5 events of the table \"Events not affecting Earth\" of the Wikipedia article \"List of solar storms\", revision 1390421296 (9 December 2026): coronal mass ejections directed elsewhere in the Solar System and seen by spacecraft, on 23 July 2012 (the July 2012 solar storm, which might have been Carrington-class), 1 September 2014, 23 July 2017, 15 February 2022 and 21 October 2025. The table gives only the day, so each event covers that UTC day. Attributes: `event`, the article it links to (2012 only); `significance`, its text, empty for 2022 and 2025; and `references`, the row's sources as DOIs or URLs (several spaceweather.com archive pages are of the day after). The article's storms that reached Earth (mostly with a month only) and its proxy events (years, most of them BCE) are left out. Converted once from that revision; later edits of the article are not followed.",
        credit: WIKIPEDIA_SOLAR_STORMS,
        url: "https://en.wikipedia.org/w/index.php?title=List_of_solar_storms&oldid=1390421296",
        files: Files::Kept(include_str!("data/wikipedia_missed_cmes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "artemis-ech-waves-poppe",
        folder: "Literature/Moon",
        name: "Electron cyclotron harmonic waves near the Moon, ARTEMIS, 2011-2024 (Poppe et al. 2025)",
        about: "2,002 intervals when ARTEMIS saw electron cyclotron harmonic (ECH) waves, electrostatic emissions between harmonics of the electron gyrofrequency, in the plasma around the Moon: 1,082 by P1 (THEMIS-B) and 920 by P2 (THEMIS-C), 16 July 2011 to 14 December 2024. Each event runs from the interval's start to its end, to the second (25 s to 110 minutes). `probe` names the spacecraft. One P1 interval, 6 November 2022, is listed with its end (21:05:35) before its start (21:15:01); it is kept with the two times swapped, and `times_swapped` is yes. Converted once from the Zenodo file.",
        credit: "Poppe (2025), Dataset for \"ARTEMIS observations of electron cyclotron harmonic waves in the lunar plasma environment\", Zenodo, https://doi.org/10.5281/zenodo.15832734, licence CC-BY-4.0; see Poppe, Halekas, Malaspina, Zhang and Angelopoulos (2025), ARTEMIS Observations of Electron Cyclotron Harmonic Waves in the Lunar Plasma Environment, GRL 52, e2025GL116971, https://doi.org/10.1029/2025GL116971.",
        url: "https://doi.org/10.5281/zenodo.15832734",
        files: Files::Kept(include_str!("data/poppe_2025_artemis_ech.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-ech-waves-liu",
        folder: "Literature/Earth",
        name: "Electron cyclotron harmonic wave events, MMS, 2015-2021 (Liu and Chen 2026)",
        about: "5,384 intervals of band-1 electron cyclotron harmonic (ECH) waves in the magnetosphere seen by all four MMS spacecraft, 3 September 2015 to 27 April 2021, the events of Liu and Chen (2026) on the scale length of ECH wave power. By the paper, an event is at least 96 s (6 points) of ECH power above the threshold across the four spacecraft, ends at a gap of more than two points below it, lies inside the magnetosphere by the magnetopause crossings of Case and Wild (2013), and was checked by eye. Each event runs from its start to its end, to the millisecond (96 s to 29 minutes). Attributes: `max_amplitude_mv_m`, the event's largest band-1 amplitude (the file's max_amp; threshold 0.01 mV/m), and `list`, 1 or 2: the deposit splits the events into two files of the same format and period, made on 2 and 15 September 2025, without saying why. The paper counts 5,387 events and calls the complete list the deposit's; the two files hold 5,384, none twice, and 132 events of one file overlap an event of the other by a few seconds. Converted once from the Zenodo .mat files.",
        credit: "Liu and Chen (2026), The Scale Length of Electron Cyclotron Harmonic Wave Power by MMS satellites (figure data), Zenodo, https://doi.org/10.5281/zenodo.23022629, licence CC-BY-4.0; see Liu and Chen (2026), The Scale Length of Electron Cyclotron Harmonic Wave Power by MMS Satellites, GRL 53, e2026GL125997, https://doi.org/10.1029/2026GL125997.",
        url: "https://doi.org/10.5281/zenodo.23022629",
        files: Files::Kept(include_str!("data/liu_2026_mms_ech.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-slow-electron-holes-shaikh",
        folder: "Literature/Earth",
        name: "Slow electron holes in the magnetosheath, MMS, 2 November 2016 (Shaikh et al. 2024)",
        about: "657 electrostatic solitary waves seen in the electric field waveforms of the four MMS spacecraft in the Earth's magnetosheath, all within 85 s on 2 November 2016 (09:31:15 to 09:32:41 UT). Shaikh et al. (2024) show that such solitary waves are slow electron holes: Debye-scale structures of positive potential moving well below the electron thermal speed. Each event runs from the solitary wave's start to its end, to the microsecond (0.6 to 11 ms); `spacecraft` is MMS1 to MMS4 (176, 220, 188 and 73 events). The counts differ from the paper's, and the deposit does not say which selection it holds: the paper collected more than 2,000 solitary waves by eye, could apply interferometry to 645, and studies the 630 of positive polarity; the four files hold 662 rows, 5 of which repeat a row of the same spacecraft (3 on MMS1, 2 on MMS4) and are kept once here. A few holes overlap the next one in the same file. Converted once from the Zenodo spreadsheets.",
        credit: "Shaikh, Vasko, Hutchinson, Kamaletdinov, Holmes, Newman and Mozer (2023), Slow Electron Holes in the Earth's Magnetosheath (data), Zenodo, https://doi.org/10.5281/zenodo.8317584, licence CC-BY-4.0; see Shaikh et al. (2024), Slow Electron Holes in the Earth's Magnetosheath, JGR Space Physics 129, e2023JA032059, https://doi.org/10.1029/2023JA032059.",
        url: "https://doi.org/10.5281/zenodo.8317584",
        files: Files::Kept(include_str!("data/shaikh_2024_mms_slow_electron_holes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "rosetta-mirror-modes-tello-fallau",
        folder: "Literature/Comets",
        name: "Mirror modes at comet 67P, Rosetta, 2014-2016 (Tello Fallau et al. 2023)",
        about: "The 565 mirror-mode signatures that Tello Fallau et al. (2023) found in the Rosetta magnetic field around comet 67P/Churyumov-Gerasimenko, 14 December 2014 to 28 February 2016: compressional, quasi-linearly polarised structures, found with the magnetic-field-only method, a magnetic field / plasma density anticorrelation and a peak/dip identification. They are mostly single events; the paper finds only one mirror-mode train. Each event runs from its beginning to its end, to the second (30 to 79 s). `pearson_b_n` is the Pearson coefficient of the field strength / density anticorrelation (-0.70 to -0.99). The file's two array indices are left out. Converted once from the Zenodo file.",
        credit: "Tello Fallau, Goetz, Simon Wedlund and Volwerk (2023), Rosetta's Mission Mirror Mode Events, Zenodo, https://doi.org/10.5281/zenodo.7685489, licence CC-BY-4.0; see Tello Fallau, Goetz, Simon Wedlund, Volwerk and Moeslinger (2023), Revisiting mirror modes in the plasma environment of comet 67P/Churyumov-Gerasimenko, Ann. Geophys. 41, 569-587, https://doi.org/10.5194/angeo-41-569-2023.",
        url: "https://doi.org/10.5281/zenodo.7685489",
        files: Files::Kept(include_str!(
            "data/tello_fallau_2023_rosetta_mirror_modes.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "juno-star-camera-dust-detections-jorgensen",
        folder: "Literature/Heliosphere",
        name: "Interplanetary dust detections by Juno's star camera, 2013-2016 (Jorgensen et al. 2021)",
        about: "The 21,156 detections that Jorgensen et al. (2021) attribute to debris from interplanetary dust impacts on Juno's solar arrays, seen by camera D of the star tracker during the cruise, 1 January 2013 to 28 June 2016. The interpretation is disputed: Pokorny et al. (2022) find that meteoroid models match neither the event rates nor their changes along the orbit, and conclude that the events are unlikely to be instantaneous impacts from the zodiacal cloud. Each event is the moment of one detection, to the millisecond. The file gives the time in Juno's on-board clock (SCLK); it is converted to UTC with NAIF's JNO_SCLKSCET.00213.tsc and naif0012.tls, and kept as `sclk_seconds`. One event per detection, not per particle: the tracking process gives each tracked object an ID (`track_id`, with `track_step` counting its detections), but the IDs are 16-bit and reused over the mission, so grouping detections into particles depends on a gap rule (15,327 to 15,700 tracks for gaps of 10 minutes to 5 s). Other attributes: `camera`, `intensity` (the centroid's CCD integral), `ra_deg` and `dec_deg` (J2000 pointing) and `angular_velocity_arcsec_s` of the tracked object. The file repeats 4 rows, kept once. Converted once from the Zenodo file.",
        credit: "Jorgensen, Benn, Connerney, Denver, Jorgensen, Andersen and Bolton (2020), Distribution of interplanetary dust detected by the Juno spacecraft and its contribution to the Zodiacal Light (IDP list), Zenodo, https://doi.org/10.5281/zenodo.3780602, licence CC-BY-4.0; see Jorgensen et al. (2021), JGR Planets 126, e2020JE006509, https://doi.org/10.1029/2020JE006509, and, against the impact interpretation, Pokorny, Szalay, Horanyi and Kuchner (2022), Modeling Meteoroid Impacts on the Juno Spacecraft, PSJ 3, 14, https://doi.org/10.3847/PSJ/ac4019. UTC from NAIF SPICE kernels JNO_SCLKSCET.00213.tsc and naif0012.tls.",
        url: "https://doi.org/10.5281/zenodo.3780602",
        files: Files::Kept(include_str!("data/jorgensen_2021_juno_idp_detections.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "galileo-dust-impacts-dds",
        folder: "Literature/Dust",
        name: "Dust impacts on Galileo's Dust Detection System, 1989-2003 (PDS)",
        about: "All 21,250 events of the impact table of the Galileo Dust Detection System (DDS), 31 December 1989 to 21 September 2003, during the cruise and around Jupiter (20,026 impacts within 0.5 AU of Jupiter), from the PDS data set GO-D-GDDS-5-DUST-V4.1 (2010). Each event is the moment of one impact, to the second; `time_error_min` is the uncertainty of that time in minutes (0 means 2/3 s): mostly 8 or 22 minutes, and 259 or 260 minutes for 3,468 impacts. `event_class` is the instrument team's class, 1 to 3 (259, 10,656 and 10,335 events): the higher the class, the more restricted the measured signals, and class 3 is generally dust impacts only. `ion_amplitude_range` (1 to 6) bins the impact charge, roughly a decade each. `speed_km_s` and `mass_g` are the derived impact speed and particle mass, with `speed_error_factor` and `mass_error_factor` (multiply and divide for the upper and lower estimates); they are left out for the 2,138 impacts whose speed could not be determined. Also kept: the spacecraft's distance to the Sun and to Jupiter (AU), its heliocentric ecliptic longitude and latitude, and the detector axis's ecliptic longitude and latitude (degrees, equinox 1950). The other columns (amplitude and rise-time codes, thresholds) are the instrument's raw codes, documented in the PDS table. Impact numbers run in order; twice (August and December 1995) the next impact's time is earlier, as listed. Converted once from galddust.tab at the PDS Planetary Plasma Interactions node.",
        credit: "Krueger, H. et al., Galileo Dust Detection System impact data, PDS data set GO-D-GDDS-5-DUST-V4.1, NASA Planetary Data System, Planetary Plasma Interactions node, volume GOMW_5003, https://pds-ppi.igpp.ucla.edu/volume/GOMW_5003/DATA/DDS/; see Gruen et al. (1995) and Krueger et al. (1999, 2001, 2006, 2009), as the PDS label cites. NASA PDS data, no licence stated.",
        url: "https://pds-ppi.igpp.ucla.edu/volume/GOMW_5003/DATA/DDS/",
        files: Files::Kept(include_str!("data/galileo_dds_impacts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "ulysses-dust-impacts-dds",
        folder: "Literature/Dust",
        name: "Dust impacts on Ulysses' Dust Detection System, 1990-2007 (PDS)",
        about: "All 6,719 events of the impact table of the Ulysses Dust Detection System (DDS), 28 October 1990 to 30 November 2007, along Ulysses' polar orbit around the Sun (1.03 to 5.4 AU, ecliptic latitudes up to 79 degrees; 588 impacts within 0.5 AU of Jupiter), from the PDS data set ULY-D-UDDS-5-DUST-V3.1 (2010). Each event is the moment of one impact, to the minute, as the table gives it. `event_class` is the instrument team's class, 0 to 3 (1,240, 463, 3,042 and 1,974 events): class 0 holds the events not put in a higher class, and class 3 is generally dust impacts only. `ion_amplitude_range` (1 to 6) bins the impact charge, roughly a decade each. `speed_km_s` and `mass_g` are the derived impact speed and particle mass, with `speed_error_factor` and `mass_error_factor` (multiply and divide for the upper and lower estimates); they are left out for the 354 impacts whose speed could not be determined. `sounder_flag` says whether the URAP radio sounder, which disturbs the DDS, was off (0, 6,636 impacts), on (1, 29) or switching within the minute (2, 54). Also kept: the spacecraft's distance to the Sun and to Jupiter (AU), its heliocentric ecliptic longitude and latitude, and the detector axis's ecliptic longitude and latitude (degrees, equinox 1950). The other columns are the instrument's raw codes, documented in the PDS table. Converted once from ulyddust.tab at the PDS Planetary Plasma Interactions node.",
        credit: "Krueger, H. et al., Ulysses Dust Detection System impact data, PDS data set ULY-D-UDDS-5-DUST-V3.1, NASA Planetary Data System, Planetary Plasma Interactions node, volume ULY_5001, https://pds-ppi.igpp.ucla.edu/volume/ULY_5001/DATA/DDS/; see Gruen et al. (1995) and Krueger et al. (1999, 2006, 2009), as the PDS label cites. NASA PDS data, no licence stated.",
        url: "https://pds-ppi.igpp.ucla.edu/volume/ULY_5001/DATA/DDS/",
        files: Files::Kept(include_str!("data/ulysses_dds_impacts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "wind-dust-impacts-waves",
        folder: "Literature/Dust",
        name: "Dust impacts on Wind seen by WAVES, 1995-2023 (Malaspina and Wilson)",
        about: "All 140,021 dust impacts of the CDAWeb data set WI_L3-DUSTIMPACT_WAVES (version 5), 1 February 1995 to 31 August 2023: impacts on the Wind spacecraft found in the snapshots of the WAVES fast time domain sampler (TDSF) by cross-correlating each waveform with typical impact shapes (Malaspina and Wilson 2016). Each event is the snapshot that holds the impact: it starts at the snapshot's start, to the millisecond, as the minor frame clock gives it (the files say this time is not yet corrected for the clock's rounding), and lasts the snapshot's duration, `duration_ms` (17.07 ms for 137,134 impacts, 68.27 ms for 2,887). **Blind intervals.** Since April 2011 the TDSF sampling rate drops to 30 kS/s every six days, and for 45 h 36 min no dust impact can be measured (Baalmann et al. 2024); the impacts here show these gaps from 4 April 2011. From 1 February to 8 July 2013 the Z dipole triggered the TDS and only spurious events were measured (40 events here), and from 25 October to 24 November 2014 an upset stopped the measurement (34 events here). So no impact in an interval does not mean no dust. The files themselves don't state these intervals. Attributes: `ch1_type` and `ch2_type`, the waveform type on each channel (Types A to D as defined by Malaspina and Wilson 2016; channel 1 also has 12,097 of Type M, which the files don't define), with `ch1_cc_value` and `ch2_cc_value`, the cross-correlation with that type; Baalmann et al. use only Types A and B. `ch1_peak_amplitude_mv` and `ch2_peak_amplitude_mv` (signed, antenna length removed), `ch1_antenna` and `ch2_antenna` (the antenna nearest the impact; channel 1 is mostly the X dipole, channel 2 the Y dipole), `ch1_impact_antenna_angle_deg` and `ch2_impact_antenna_angle_deg` (clockwise from the Earth-Sun line, so negative), `x_antenna_cut` (0 before the X antenna was first cut, on 3 August 2000) and `location` (clear; magnetosphere, 843; moon, 1), the team's flag for Wind inside the magnetosphere or near the Moon. `tds_event_number` identifies the waveform within its day. Each day without an impact is one record of fill values in the files; those 1,417 records are left out. Converted once from the 10,471 daily CDF files at SPDF.",
        credit: "Malaspina, Wilson III, Goetz and MacDowall (2021), Wind Plasma and Radio Waves (WAVES) Time Domain Sampler (TDS) Dust Impact, Level 3, 1 s Data, NASA Space Physics Data Facility, https://doi.org/10.48322/635a-nc73, licence CDLA-Permissive-1.0; please also cite Bougeret et al. (1995), Space Sci. Rev. 71, 231, https://doi.org/10.1007/BF00751331, Malaspina et al. (2014), GRL 41, 266, https://doi.org/10.1002/2013GL058786, and Malaspina and Wilson (2016), A Database of Interplanetary and Interstellar Dust Detected by the Wind Spacecraft, JGR 121, 9369, https://doi.org/10.1002/2016JA023209. Blind intervals from Baalmann et al. (2024), A&A 689, A329, https://doi.org/10.1051/0004-6361/202450069.",
        url: "https://doi.org/10.48322/635a-nc73",
        files: Files::Kept(include_str!("data/wind_waves_dust_impacts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "imap-idex-candidate-dust-impacts",
        folder: "Literature/Dust",
        name: "Candidate dust impacts on IMAP's IDEX, 2025-2026 (IDEX team, preliminary)",
        about: "The 86 candidate dust impacts on IMAP's Interstellar Dust Experiment (IDEX), 26 November 2025 to 31 July 2026, from the manually curated list in the IMAP Calibration and Measurement Algorithms Document (CMAD, 29 October 2026). The CMAD says this list should supersede the events flagged by the pipeline's dust-hit classifier: the IDEX data are preliminary. In the L2A files, the dust-hit flag marks 75 events: 66 are on the list and 9 are not, and 2 listed events lack the flag. Each event is the moment of one impact, to the millisecond, as the list gives it. For the 68 candidates from 16 February 2026, the matching event of the CDAWeb data set IMAP_IDEX_L2A_SCI-10DAYS (version 3) is found within 5 ms, and its values are kept: `l2a_epoch`, its time (0.6 ms earlier to 2.5 ms later than the list's); the impact charge on the target low and high channels and the ion grid (`*_charge_pc`), with the velocity and mass estimates from each (`*_velocity_km_s`, `*_mass_kg`), left out where the pipeline suppresses them (saturated channels); `spin_phase_deg`; `longitude_deg` and `latitude_deg`, the direction of the event in ECLIPJ2000 as the files define it; `solar_longitude_deg` of IMAP; and `dust_hit_flag` (1 for 66, 0 for 2). The 18 candidates before 16 February 2026 have no L2A file at SPDF (the files start on 9 February 2026), so they have their time only. A snapshot: newer candidates need a new version of the list.",
        credit: "IMAP IDEX team, Candidate Dust Event Times, IMAP Calibration and Measurement Algorithms Document (CMAD), 29 October 2026, https://spdf.gsfc.nasa.gov/pub/data/imap/documents/cmad/IMAP_CMAD_20261029.pdf; event values from the IMAP IDEX Level-2A 10-day data (IMAP_IDEX_L2A_SCI-10DAYS, version 3), NASA Space Physics Data Facility, https://spdf.gsfc.nasa.gov/pub/data/imap/idex/l2a/. IMAP Mission PI: D. J. McComas, Princeton University (contract 80GSFC19C0027). IMAP data are publicly released and citable; no licence stated.",
        url: "https://spdf.gsfc.nasa.gov/pub/data/imap/idex/",
        files: Files::Kept(include_str!("data/imap_idex_candidate_dust_events.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "storms-solar-wind-drivers-marchezi",
        folder: "Literature/Earth",
        name: "Geomagnetic storms with their solar wind driver, 1995-2024 (Marchezi and Pinto)",
        about: "821 geomagnetic storms from January 1995 to November 2024, each with its phases from the SYM-H index and its solar wind driver. Each event runs from the start of the initial phase to the end of the recovery phase, to the minute. Attributes: `main_phase_start`, `symh_minimum_time`, `symh_minimum_nt` (every storm reaches -50 nT or below; the lowest is -518 nT), `driver` (ICME 304, HSS 305, Undefined 212) and `storm_number`, the catalogue's own number, with gaps (it starts at 2 and ends at 861). Marchezi et al. (2026) use the 609 ICME- and HSS-driven storms of this catalogue to study dB/dt spikes; the deposit itself gives no description of the method. Converted once from the Zenodo file classified_geomagnetic_storms_two_stage_3.csv.",
        credit: "Marchezi and Pinto (2025), Catalog of Geomagnetic Storms, Associated Solar Wind Drivers (ICMEs and HSSs), and the Sym-H intensity, Zenodo, https://doi.org/10.5281/zenodo.17967225, licence CC-BY-4.0; see Marchezi, Keesee, Coughlan, Mukundan, Pinto, Da Silva, Alves, Connor and Hampton (2026), On the Effects of the Solar Wind Structure in the Global Distribution of dBH/dt Spikes During Geomagnetic Storms, JGR Space Physics 131, e2025JA034994, https://doi.org/10.1029/2025JA034994.",
        url: "https://doi.org/10.5281/zenodo.17967225",
        files: Files::Kept(include_str!("data/marchezi_2025_storm_drivers.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "solar-wind-structure-cme-richardson",
        folder: RICHARDSON_FOLDER,
        name: "CME-related flows at Earth since 1963 (Richardson)",
        about: "1,031 intervals of flows from coronal mass ejections: interplanetary CMEs with their upstream shocks and sheaths. Occasionally such a structure starts at the passage of its shock, from Richardson's classification of near-Earth solar wind since the start of OMNI in November 1963 (category 1; count of version 3, which runs to January 2026). The classification is mainly from the solar wind plasma and magnetic field, as described in Richardson and Cane (2012); in data gaps it also uses cosmic ray intensities and geomagnetic indices. The list gives only the start of each structure, to about the hour: each event runs until the next structure starts, and the last until the list's end mark. The classification was made in stages since 1999, so its criteria may not be uniform, and the transitions to and from slow wind can be subjective. On 14 April 2004 a start is listed twice; it is one structure here. Read on each run from the deposit's latest version at Harvard Dataverse, which grows.",
        credit: RICHARDSON,
        url: "https://doi.org/10.7910/DVN/P4X3IZ",
        files: Files::Linked {
            index: RICHARDSON_INDEX,
            pattern: "/api/access/datafile/*",
        },
        read: richardson_structures,
        part: "1",
    },
    List {
        key: "solar-wind-structure-corotating-streams-richardson",
        folder: RICHARDSON_FOLDER,
        name: "Corotating high-speed streams at Earth since 1963 (Richardson)",
        about: "2,148 intervals of corotating high-speed streams from coronal holes, typically faster than about 450 km/s, with the stream interaction region at their leading edge, from Richardson's classification of near-Earth solar wind since the start of OMNI in November 1963 (category 2; count of version 3, which runs to January 2026). The classification is mainly from the solar wind plasma and magnetic field, as described in Richardson and Cane (2012); in data gaps it also uses cosmic ray intensities and geomagnetic indices. The list gives only the start of each structure, to about the hour: each event runs until the next structure starts, and the last until the list's end mark. The classification was made in stages since 1999, so its criteria may not be uniform, and the transitions to and from slow wind can be subjective. On 14 April 2004 a start is listed twice; it is one structure here. Read on each run from the deposit's latest version at Harvard Dataverse, which grows.",
        credit: RICHARDSON,
        url: "https://doi.org/10.7910/DVN/P4X3IZ",
        files: Files::Linked {
            index: RICHARDSON_INDEX,
            pattern: "/api/access/datafile/*",
        },
        read: richardson_structures,
        part: "2",
    },
    List {
        key: "solar-wind-structure-slow-wind-richardson",
        folder: RICHARDSON_FOLDER,
        name: "Slow solar wind at Earth since 1963 (Richardson)",
        about: "2,443 intervals of slower interstream solar wind, typically from the streamer belt, from Richardson's classification of near-Earth solar wind since the start of OMNI in November 1963 (category 3; count of version 3, which runs to January 2026). The classification is mainly from the solar wind plasma and magnetic field, as described in Richardson and Cane (2012); in data gaps it also uses cosmic ray intensities and geomagnetic indices. The list gives only the start of each structure, to about the hour: each event runs until the next structure starts, and the last until the list's end mark. The classification was made in stages since 1999, so its criteria may not be uniform, and the transitions to and from slow wind can be subjective. On 14 April 2004 a start is listed twice; it is one structure here. Read on each run from the deposit's latest version at Harvard Dataverse, which grows.",
        credit: RICHARDSON,
        url: "https://doi.org/10.7910/DVN/P4X3IZ",
        files: Files::Linked {
            index: RICHARDSON_INDEX,
            pattern: "/api/access/datafile/*",
        },
        read: richardson_structures,
        part: "3",
    },
    List {
        key: "solar-wind-structure-unclear-richardson",
        folder: RICHARDSON_FOLDER,
        name: "Unclear solar wind intervals at Earth since 1963 (Richardson)",
        about: "349 intervals of solar wind whose classification is unclear or uncertain, for instance because of data gaps, from Richardson's classification of near-Earth solar wind since the start of OMNI in November 1963 (category 0; count of version 3, which runs to January 2026). The classification is mainly from the solar wind plasma and magnetic field, as described in Richardson and Cane (2012); in data gaps it also uses cosmic ray intensities and geomagnetic indices. The list gives only the start of each structure, to about the hour: each event runs until the next structure starts, and the last until the list's end mark. The classification was made in stages since 1999, so its criteria may not be uniform, and the transitions to and from slow wind can be subjective. On 14 April 2004 a start is listed twice; it is one structure here. Read on each run from the deposit's latest version at Harvard Dataverse, which grows.",
        credit: RICHARDSON,
        url: "https://doi.org/10.7910/DVN/P4X3IZ",
        files: Files::Linked {
            index: RICHARDSON_INDEX,
            pattern: "/api/access/datafile/*",
        },
        read: richardson_structures,
        part: "0",
    },
    List {
        key: "bow-shock-double-star-tc1-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Bow shock crossings, Double Star TC1, 2004-2007 (Nguyen et al.)",
        about: "846 crossings of Earth's bow shock by Double Star TC1, 2004-2007, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1). Each event is the window around the crossing that the file gives (10 minutes). The Cluster 1 list of the same deposit is already published, from AMDA (Cluster1_BS_crossings_Nguyen2021), which puts the crossing in the middle of the window. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Bow_Shock/TC1_BS_Crossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "bow-shock-cluster-3-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Bow shock crossings, Cluster 3, 2001-2009 (Nguyen et al.)",
        about: "2,005 crossings of Earth's bow shock by Cluster 3, 2001-2009, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1). Each event is the window around the crossing that the file gives (10 minutes). The Cluster 1 list of the same deposit is already published, from AMDA (Cluster1_BS_crossings_Nguyen2021), which puts the crossing in the middle of the window. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Bow_Shock/cluster3_bs_Crossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "bow-shock-themis-a-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Bow shock crossings, THEMIS A, 2007-2018 (Nguyen et al.)",
        about: "1,590 crossings of Earth's bow shock by THEMIS A, 2007-2018, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1). Each event is the window around the crossing that the file gives (10 minutes to 54 minutes). The Cluster 1 list of the same deposit is already published, from AMDA (Cluster1_BS_crossings_Nguyen2021), which puts the crossing in the middle of the window. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Bow_Shock/THA_BS_crossings_2007_2019.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "bow-shock-themis-b-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Bow shock crossings, THEMIS B, 2007-2009 (Nguyen et al.)",
        about: "1,030 crossings of Earth's bow shock by THEMIS B, 2007-2009, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1). Each event is the window around the crossing that the file gives (10 minutes to 62 minutes). The Cluster 1 list of the same deposit is already published, from AMDA (Cluster1_BS_crossings_Nguyen2021), which puts the crossing in the middle of the window. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Bow_Shock/THB_BS_crossings_2007_2009.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "bow-shock-themis-c-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Bow shock crossings, THEMIS C, 2007-2009 (Nguyen et al.)",
        about: "1,238 crossings of Earth's bow shock by THEMIS C, 2007-2009, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1). Each event is the window around the crossing that the file gives (10 minutes to 47 minutes). The Cluster 1 list of the same deposit is already published, from AMDA (Cluster1_BS_crossings_Nguyen2021), which puts the crossing in the middle of the window. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Bow_Shock/THC_BS_crossings_2007_2009.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "bow-shock-themis-d-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Bow shock crossings, THEMIS D, 2007-2018 (Nguyen et al.)",
        about: "1,520 crossings of Earth's bow shock by THEMIS D, 2007-2018, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1). Each event is the window around the crossing that the file gives (10 minutes to 82 minutes). The Cluster 1 list of the same deposit is already published, from AMDA (Cluster1_BS_crossings_Nguyen2021), which puts the crossing in the middle of the window. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Bow_Shock/THD_BS_crossings_2007_2019.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "bow-shock-themis-e-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Bow shock crossings, THEMIS E, 2007-2018 (Nguyen et al.)",
        about: "1,511 crossings of Earth's bow shock by THEMIS E, 2007-2018, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1). Each event is the window around the crossing that the file gives (10 minutes to 68 minutes). The Cluster 1 list of the same deposit is already published, from AMDA (Cluster1_BS_crossings_Nguyen2021), which puts the crossing in the middle of the window. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Bow_Shock/THE_BS_crossings_2007_2019.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-double-star-tc1-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, Double Star TC1, 2004-2007 (Nguyen et al.)",
        about: "931 crossings of Earth's magnetopause by Double Star TC1, 2004-2007, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/TC1_mp_Crossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-cluster-1-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, Cluster 1, 2001-2012 (Nguyen et al.)",
        about: "1,813 crossings of Earth's magnetopause by Cluster 1, 2001-2012, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/cluster1Crossings(1).csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-cluster-3-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, Cluster 3, 2001-2009 (Nguyen et al.)",
        about: "1,534 crossings of Earth's magnetopause by Cluster 3, 2001-2009, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/cluster3Crossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-themis-a-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, THEMIS A, 2007-2019 (Nguyen et al.)",
        about: "2,824 crossings of Earth's magnetopause by THEMIS A, 2007-2019, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/themisACrossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-themis-b-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, THEMIS B, 2007-2009 (Nguyen et al.)",
        about: "373 crossings of Earth's magnetopause by THEMIS B, 2007-2009, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/themisB_mp_Crossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-themis-c-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, THEMIS C, 2007-2009 (Nguyen et al.)",
        about: "658 crossings of Earth's magnetopause by THEMIS C, 2007-2009, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/themisC_mp_Crossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-themis-d-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, THEMIS D, 2007-2016 (Nguyen et al.)",
        about: "2,020 crossings of Earth's magnetopause by THEMIS D, 2007-2016, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/themisDCrossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-themis-e-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause crossings, THEMIS E, 2007-2019 (Nguyen et al.)",
        about: "2,726 crossings of Earth's magnetopause by THEMIS E, 2007-2019, found by the gradient boosting classifier of near-Earth regions of Nguyen et al. (2022, part 1) and used for the magnetopause shape and location of Nguyen et al. (2022, parts 2 to 4). Each event is the window around the crossing that the file gives (1 hour). `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_Crossings/themisECrossings.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-flows-mms-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause plasma flow signatures, MMS, 2015-2019 (Nguyen et al.)",
        about: "1,511 plasma flow signatures at Earth's magnetopause seen by MMS, 2015-2019, found by the authors' plasma flow classifier (8 s to 3 minutes each). The repository's README calls this list type magnetic reconnection jets; its folder calls them magnetopause plasma flow signatures. No paper in the repository describes this classifier. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_plasma_flow/MMS_mp_flow.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-flows-double-star-tc1-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause plasma flow signatures, Double Star TC1, 2004-2007 (Nguyen et al.)",
        about: "806 plasma flow signatures at Earth's magnetopause seen by Double Star TC1, 2004-2007, found by the authors' plasma flow classifier (8 s to 3 minutes each). The repository's README calls this list type magnetic reconnection jets; its folder calls them magnetopause plasma flow signatures. No paper in the repository describes this classifier. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_plasma_flow/TC_mp_flow.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-flows-themis-a-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause plasma flow signatures, THEMIS A, 2007-2018 (Nguyen et al.)",
        about: "5,245 plasma flow signatures at Earth's magnetopause seen by THEMIS A, 2007-2018, found by the authors' plasma flow classifier (10 s to 15 minutes each). The repository's README calls this list type magnetic reconnection jets; its folder calls them magnetopause plasma flow signatures. No paper in the repository describes this classifier. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_plasma_flow/themisA_mp_flow.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-flows-themis-b-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause plasma flow signatures, THEMIS B, 2007-2009 (Nguyen et al.)",
        about: "455 plasma flow signatures at Earth's magnetopause seen by THEMIS B, 2007-2009, found by the authors' plasma flow classifier (10 s to 20 minutes each). The repository's README calls this list type magnetic reconnection jets; its folder calls them magnetopause plasma flow signatures. No paper in the repository describes this classifier. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_plasma_flow/themisB_mp_flow.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-flows-themis-c-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause plasma flow signatures, THEMIS C, 2007-2009 (Nguyen et al.)",
        about: "1,682 plasma flow signatures at Earth's magnetopause seen by THEMIS C, 2007-2009, found by the authors' plasma flow classifier (10 s to 5 minutes each). The repository's README calls this list type magnetic reconnection jets; its folder calls them magnetopause plasma flow signatures. No paper in the repository describes this classifier. `probability` is not given in this file. `row` is the file's row (from 0). The file repeats 22 rows; a repeated row is one event here. Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_plasma_flow/themisC_mp_flow.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-flows-themis-d-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause plasma flow signatures, THEMIS D, 2007-2016 (Nguyen et al.)",
        about: "3,724 plasma flow signatures at Earth's magnetopause seen by THEMIS D, 2007-2016, found by the authors' plasma flow classifier (10 s to 16 minutes each). The repository's README calls this list type magnetic reconnection jets; its folder calls them magnetopause plasma flow signatures. No paper in the repository describes this classifier. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_plasma_flow/themisD_mp_flow.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "magnetopause-flows-themis-e-nguyen",
        folder: NGUYEN_FOLDER,
        name: "Magnetopause plasma flow signatures, THEMIS E, 2007-2018 (Nguyen et al.)",
        about: "5,131 plasma flow signatures at Earth's magnetopause seen by THEMIS E, 2007-2018, found by the authors' plasma flow classifier (10 s to 16 minutes each). The repository's README calls this list type magnetic reconnection jets; its folder calls them magnetopause plasma flow signatures. No paper in the repository describes this classifier. `probability` is the classifier's probability for the event. `row` is the file's row (from 0). Read on each run from version 1.0 of the authors' Zenodo deposit.",
        credit: NGUYEN,
        url: "https://doi.org/10.5281/zenodo.5668298",
        files: Files::Zipped {
            url: NGUYEN_ZIP,
            pattern: "*/Magnetopause_plasma_flow/themisE_mp_flow.csv",
        },
        read: nguyen_events,
        part: "",
    },
    List {
        key: "mms-dayside-solar-wind-toy-edens",
        folder: TOY_EDENS_FOLDER,
        name: "MMS dayside solar wind intervals, 2015-2026 (Toy-Edens et al. 2024)",
        about: "19,576 intervals of 15 minutes or more when an MMS spacecraft was in the solar wind on the dayside, September 2015 to March 2026: 13,472 from the paper's release and 6,104 added in November 2026. Each region comes from the authors' unsupervised clustering of 1-minute MMS data on the dayside (features of the FPI ion energy spectrum, the magnetic field strength normalised to 50 nT and the ion temperature), with its labels then cleaned; an interval is a stretch of at least 15 minutes when the spacecraft stayed in the region. The authors warn that only changes of region end an interval, so a data gap inside one can make it look longer than it is; their 1-minute table on Zenodo gives the exact timing. `probe` is mms1 to mms4. That 1-minute table (1.4 GB, with positions and the name of each transition, such as bow shock or magnetopause) is not read here. Read on each run from Zenodo.",
        credit: TOY_EDENS,
        url: "https://doi.org/10.5281/zenodo.24281436",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/24281436/files/solar_wind_region_list.csv/content",
            "https://zenodo.org/api/records/24281436/files/solar_wind_region_list_additions_20261116..csv/content",
        ]),
        read: toy_edens_regions,
        part: "",
    },
    List {
        key: "mms-dayside-ion-foreshock-toy-edens",
        folder: TOY_EDENS_FOLDER,
        name: "MMS dayside ion foreshock intervals, 2015-2026 (Toy-Edens et al. 2024)",
        about: "10,993 intervals of 15 minutes or more when an MMS spacecraft was in the ion foreshock on the dayside, October 2015 to March 2026: 7,782 from the paper's release and 3,211 added in November 2026. Each region comes from the authors' unsupervised clustering of 1-minute MMS data on the dayside (features of the FPI ion energy spectrum, the magnetic field strength normalised to 50 nT and the ion temperature), with its labels then cleaned; an interval is a stretch of at least 15 minutes when the spacecraft stayed in the region. The authors warn that only changes of region end an interval, so a data gap inside one can make it look longer than it is; their 1-minute table on Zenodo gives the exact timing. `probe` is mms1 to mms4. That 1-minute table (1.4 GB, with positions and the name of each transition, such as bow shock or magnetopause) is not read here. Read on each run from Zenodo.",
        credit: TOY_EDENS,
        url: "https://doi.org/10.5281/zenodo.24281436",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/24281436/files/ion_foreshock_region_list.csv/content",
            "https://zenodo.org/api/records/24281436/files/ion_foreshock_region_list_additions_20261116.csv/content",
        ]),
        read: toy_edens_regions,
        part: "",
    },
    List {
        key: "mms-dayside-magnetosheath-toy-edens",
        folder: TOY_EDENS_FOLDER,
        name: "MMS dayside magnetosheath intervals, 2015-2026 (Toy-Edens et al. 2024)",
        about: "12,767 intervals of 15 minutes or more when an MMS spacecraft was in the magnetosheath on the dayside, September 2015 to March 2026: 10,450 from the paper's release and 2,317 added in November 2026. Each region comes from the authors' unsupervised clustering of 1-minute MMS data on the dayside (features of the FPI ion energy spectrum, the magnetic field strength normalised to 50 nT and the ion temperature), with its labels then cleaned; an interval is a stretch of at least 15 minutes when the spacecraft stayed in the region. The authors warn that only changes of region end an interval, so a data gap inside one can make it look longer than it is; their 1-minute table on Zenodo gives the exact timing. `probe` is mms1 to mms4. That 1-minute table (1.4 GB, with positions and the name of each transition, such as bow shock or magnetopause) is not read here. Read on each run from Zenodo.",
        credit: TOY_EDENS,
        url: "https://doi.org/10.5281/zenodo.24281436",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/24281436/files/magnetosheath_region_list.csv/content",
            "https://zenodo.org/api/records/24281436/files/magnetosheath_region_list_additions_20261116..csv/content",
        ]),
        read: toy_edens_regions,
        part: "",
    },
    List {
        key: "mms-dayside-magnetosphere-toy-edens",
        folder: TOY_EDENS_FOLDER,
        name: "MMS dayside magnetosphere intervals, 2015-2026 (Toy-Edens et al. 2024)",
        about: "8,055 intervals of 15 minutes or more when an MMS spacecraft was in the magnetosphere on the dayside, September 2015 to March 2026: 7,036 from the paper's release and 1,019 added in November 2026. Each region comes from the authors' unsupervised clustering of 1-minute MMS data on the dayside (features of the FPI ion energy spectrum, the magnetic field strength normalised to 50 nT and the ion temperature), with its labels then cleaned; an interval is a stretch of at least 15 minutes when the spacecraft stayed in the region. The authors warn that only changes of region end an interval, so a data gap inside one can make it look longer than it is; their 1-minute table on Zenodo gives the exact timing. `probe` is mms1 to mms4. That 1-minute table (1.4 GB, with positions and the name of each transition, such as bow shock or magnetopause) is not read here. Read on each run from Zenodo.",
        credit: TOY_EDENS,
        url: "https://doi.org/10.5281/zenodo.24281436",
        files: Files::Remote(&[
            "https://zenodo.org/api/records/24281436/files/magnetosphere_region_list.csv/content",
            "https://zenodo.org/api/records/24281436/files/magnetosphere_region_list_additions_20261116..csv/content",
        ]),
        read: toy_edens_regions,
        part: "",
    },
    List {
        key: "type-iii-wind-hfc",
        folder: "Literature/Sun/Type III radio bursts (HELIO HFC)",
        name: "Type III radio bursts, Wind/WAVES RAD2, 1996-2011 (HELIO HFC)",
        about: TYPE_III_ABOUT,
        credit: TYPE_III,
        url: "https://voparis-helio.obspm.fr/hfc-gui/",
        files: Files::Kept(include_str!("data/hfc_type_iii_wind.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "type-iii-stereo-a-hfc",
        folder: "Literature/Sun/Type III radio bursts (HELIO HFC)",
        name: "Type III radio bursts, STEREO-A/WAVES HFR, 2007-2011 (HELIO HFC)",
        about: TYPE_III_ABOUT,
        credit: TYPE_III,
        url: "https://voparis-helio.obspm.fr/hfc-gui/",
        files: Files::Kept(include_str!("data/hfc_type_iii_stereo_a.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "type-iii-stereo-b-hfc",
        folder: "Literature/Sun/Type III radio bursts (HELIO HFC)",
        name: "Type III radio bursts, STEREO-B/WAVES HFR, 2007-2011 (HELIO HFC)",
        about: TYPE_III_ABOUT,
        credit: TYPE_III,
        url: "https://voparis-helio.obspm.fr/hfc-gui/",
        files: Files::Kept(include_str!("data/hfc_type_iii_stereo_b.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-sirs-allen",
        folder: "Literature/Heliosphere/PSP-era SIRs (Allen et al. 2021)",
        name: "Stream interaction regions at Parker Solar Probe, orbits 1-5 (Allen et al. 2021)",
        about: "SIRs and CIRs seen by Parker Solar Probe in orbits 1 to 5, 2018-2020: time of peak pressure (the interface), distance, peak pressure, field and density, speed range, whether STEREO-A and L1 saw it too, whether it is a CIR (seen a rotation earlier), had a shock, or sat near a current sheet crossing, and the ambiguous flag (0 clean). Converted once from the paper's Table 1; the living version the paper announces is no longer online.",
        credit: ALLEN,
        url: "https://doi.org/10.1051/0004-6361/202039833",
        files: Files::Kept(include_str!("data/allen_2021_psp_sirs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "stereo-a-sirs-allen",
        folder: "Literature/Heliosphere/PSP-era SIRs (Allen et al. 2021)",
        name: "Stream interaction regions at STEREO-A matching PSP's, 2018-2019 (Allen et al. 2021)",
        about: "The SIRs and CIRs STEREO-A saw that match Parker Solar Probe's (`psp_events` gives their numbers in the PSP list), with the same quantities. Converted once from the paper's Table 2.",
        credit: ALLEN,
        url: "https://doi.org/10.1051/0004-6361/202039833",
        files: Files::Kept(include_str!("data/allen_2021_stereo_a_sirs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "l1-sirs-allen",
        folder: "Literature/Heliosphere/PSP-era SIRs (Allen et al. 2021)",
        name: "Stream interaction regions at L1 matching PSP's, 2018-2019 (Allen et al. 2021)",
        about: "The SIRs and CIRs ACE and Wind saw at L1 that match Parker Solar Probe's (`psp_events` gives their numbers in the PSP list), with the same quantities. Converted once from the paper's Table 3.",
        credit: ALLEN,
        url: "https://doi.org/10.1051/0004-6361/202039833",
        files: Files::Kept(include_str!("data/allen_2021_l1_sirs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "soda-shocks-psp",
        folder: "Literature/Heliosphere/SODA interplanetary shocks",
        name: "Interplanetary shocks at Parker Solar Probe (SODA)",
        about: SODA_ABOUT,
        credit: SODA,
        url: "https://parker.gsfc.nasa.gov/shocks.html",
        files: Files::Remote(&[SODA_FILE]),
        read: soda_shocks,
        part: "PSP",
    },
    List {
        key: "soda-shocks-solar-orbiter",
        folder: "Literature/Heliosphere/SODA interplanetary shocks",
        name: "Interplanetary shocks at Solar Orbiter (SODA)",
        about: SODA_ABOUT,
        credit: SODA,
        url: "https://parker.gsfc.nasa.gov/shocks.html",
        files: Files::Remote(&[SODA_FILE]),
        read: soda_shocks,
        part: "SLO",
    },
    List {
        key: "soda-shocks-stereo-a",
        folder: "Literature/Heliosphere/SODA interplanetary shocks",
        name: "Interplanetary shocks at STEREO-A (SODA)",
        about: SODA_ABOUT,
        credit: SODA,
        url: "https://parker.gsfc.nasa.gov/shocks.html",
        files: Files::Remote(&[SODA_FILE]),
        read: soda_shocks,
        part: "STA",
    },
    List {
        key: "lassos-icmes-helios",
        folder: LASSOS_FOLDER,
        name: "ICMEs at Helios 1 and 2, 1975-1980 (LASSOS)",
        about: LASSOS_ABOUT,
        credit: LASSOS,
        url: "https://science.gsfc.nasa.gov/lassos/ICME_catalogs/helios-catalog.shtml",
        files: Files::Remote(&[
            "https://science.gsfc.nasa.gov/lassos/assets/catalogs/ICMEcatalog_Helios_web.json",
        ]),
        read: lassos_icmes,
        part: "",
    },
    List {
        key: "lassos-icmes-messenger",
        folder: LASSOS_FOLDER,
        name: "ICMEs at MESSENGER, 2007-2015 (LASSOS)",
        about: LASSOS_ABOUT,
        credit: LASSOS,
        url: "https://science.gsfc.nasa.gov/lassos/ICME_catalogs/messenger-catalog.shtml",
        files: Files::Remote(&[
            "https://science.gsfc.nasa.gov/lassos/assets/catalogs/ICMEcatalog_MESSENGER_web.json",
        ]),
        read: lassos_icmes,
        part: "",
    },
    List {
        key: "lassos-icmes-psp",
        folder: LASSOS_FOLDER,
        name: "ICMEs at Parker Solar Probe (LASSOS)",
        about: LASSOS_ABOUT,
        credit: LASSOS,
        url: "https://science.gsfc.nasa.gov/lassos/ICME_catalogs/parker-catalog.shtml",
        files: Files::Remote(&[
            "https://science.gsfc.nasa.gov/lassos/assets/catalogs/ICMEcatalog_Parker_web.json",
        ]),
        read: lassos_icmes,
        part: "",
    },
    List {
        key: "lassos-icmes-solar-orbiter",
        folder: LASSOS_FOLDER,
        name: "ICMEs at Solar Orbiter (LASSOS)",
        about: LASSOS_ABOUT,
        credit: LASSOS,
        url: "https://science.gsfc.nasa.gov/lassos/ICME_catalogs/solo-catalog.shtml",
        files: Files::Remote(&[
            "https://science.gsfc.nasa.gov/lassos/assets/catalogs/ICMEcatalog_Orbiter_web.json",
        ]),
        read: lassos_icmes,
        part: "",
    },
    List {
        key: "lassos-icmes-stereo",
        folder: LASSOS_FOLDER,
        name: "ICMEs at STEREO A and B (LASSOS)",
        about: LASSOS_ABOUT,
        credit: LASSOS,
        url: "https://science.gsfc.nasa.gov/lassos/ICME_catalogs/stereo-catalog.shtml",
        files: Files::Remote(&[
            "https://science.gsfc.nasa.gov/lassos/assets/catalogs/ICMEcatalog_STEREO_web.json",
        ]),
        read: lassos_icmes,
        part: "",
    },
    tums!(
        "Earth",
        "SLAMS",
        "earth-slams",
        "Short large-amplitude magnetic structures (SLAMS)",
        "Short large-amplitude magnetic structures (SLAMS): steepened magnetic pulsations of the quasi-parallel foreshock, several times the ambient field."
    ),
    tums!(
        "Earth",
        "HFA",
        "earth-hfa",
        "Hot flow anomalies",
        "Hot flow anomalies (HFAs): cores of hot, deflected and depleted plasma formed where an interplanetary discontinuity meets the bow shock."
    ),
    tums!(
        "Earth",
        "HFA/EOF",
        "earth-hfa-eof",
        "Edge-of-foreshock hot flow anomalies (HFA/EOF)",
        "The structures TUMS types \"HFA/Edge of Foreshock (EOF)\"."
    ),
    tums!(
        "Earth",
        "SHFA",
        "earth-shfa",
        "Spontaneous hot flow anomalies",
        "Spontaneous hot flow anomalies (SHFAs): structures like hot flow anomalies that form in the foreshock without an interplanetary discontinuity."
    ),
    tums!(
        "Earth",
        "FC",
        "earth-fc",
        "Foreshock cavities and traveling foreshocks",
        "The structures TUMS types \"Foreshock cavity/Traveling foreshock (FC)\"."
    ),
    tums!(
        "Earth",
        "FB",
        "earth-fb",
        "Foreshock bubbles",
        "Foreshock bubbles (FBs): large structures formed upstream of the bow shock where foreshock ions meet an interplanetary discontinuity, with a shock ahead of them."
    ),
    tums!(
        "Earth",
        "Caviton",
        "earth-caviton",
        "Foreshock cavitons",
        "Foreshock cavitons: small depressions of the magnetic field and density in the foreshock, bounded by compressions."
    ),
    tums!(
        "Earth",
        "DH",
        "earth-dh",
        "Foreshock density holes",
        "Foreshock density holes (DH): short drops of the plasma density in the foreshock."
    ),
    tums!(
        "Earth",
        "Unknown",
        "earth-unknown",
        "Unclassified upstream transients",
        "Upstream transients TUMS lists without a type (\"Unknown\")."
    ),
    tums!(
        "Mars",
        "SLAMS",
        "mars-slams",
        "Short large-amplitude magnetic structures (SLAMS)",
        "Short large-amplitude magnetic structures (SLAMS): steepened magnetic pulsations of the quasi-parallel foreshock, several times the ambient field."
    ),
    tums!(
        "Mars",
        "HFA",
        "mars-hfa",
        "Hot flow anomalies",
        "Hot flow anomalies (HFAs): cores of hot, deflected and depleted plasma formed where an interplanetary discontinuity meets the bow shock."
    ),
    tums!(
        "Mars",
        "*",
        "mars-other",
        "Other upstream structures",
        "The structures TUMS lists at Mars too rarely for a list of their own; `type` says which (TUMS's code: FB foreshock bubble, FC foreshock cavity, SHFA spontaneous hot flow anomaly, HFA/EOF, Unknown...)."
    ),
    tums!(
        "Mercury",
        "SLAMS",
        "mercury-slams",
        "Short large-amplitude magnetic structures (SLAMS)",
        "Short large-amplitude magnetic structures (SLAMS): steepened magnetic pulsations of the quasi-parallel foreshock, several times the ambient field."
    ),
    tums!(
        "Mercury",
        "HFA",
        "mercury-hfa",
        "Hot flow anomalies",
        "Hot flow anomalies (HFAs): cores of hot, deflected and depleted plasma formed where an interplanetary discontinuity meets the bow shock."
    ),
    tums!(
        "Venus",
        "FC",
        "venus-fc",
        "Foreshock cavities and traveling foreshocks",
        "The structures TUMS types \"Foreshock cavity/Traveling foreshock (FC)\"."
    ),
    tums!(
        "Venus",
        "HFA",
        "venus-hfa",
        "Hot flow anomalies",
        "Hot flow anomalies (HFAs): cores of hot, deflected and depleted plasma formed where an interplanetary discontinuity meets the bow shock."
    ),
    tums!(
        "Venus",
        "*",
        "venus-other",
        "Other upstream structures",
        "The structures TUMS lists at Venus too rarely for a list of their own; `type` says which (TUMS's code: SLAMS, SHFA spontaneous hot flow anomaly...)."
    ),
    tums!(
        "Saturn",
        "HFA",
        "saturn-hfa",
        "Hot flow anomalies",
        "Hot flow anomalies (HFAs): cores of hot, deflected and depleted plasma formed where an interplanetary discontinuity meets the bow shock."
    ),
    tums!(
        "Jupiter",
        "*",
        "jupiter-other",
        "Upstream structures",
        "The few structures TUMS lists at Jupiter; `type` says which (TUMS's code: SLAMS, HFA hot flow anomaly)."
    ),
    List {
        key: "goes-xray-flares",
        folder: "Literature/Sun",
        name: "Solar X-ray flares seen by GOES, 1975-2026 (NOAA)",
        about: "The 97,621 solar flares of NOAA's GOES soft X-ray event list, 1 September 1975 to 13 December 2026, as the HELIO Heliophysics Event Catalogue keeps it (table goes_sxr_flare, copied 14 December 2026). Each event runs from the flare's start to its end in the 1-8 Å channel; `peak_time` is the X-ray maximum. `xray_class` is the class as NOAA reported it (A to X), and `peak_flux_w_m2` is the flux that class stands for; NOAA's later rescaling of the GOES 1-15 fluxes is not applied. Where NOAA tied the flare to a region, `noaa_ar` is the active region number and `lat_hg_deg`, `long_hg_deg` and `long_carr_deg` its heliographic position; `optical_class` is the H-alpha importance. The 1975 flares carry a class letter without a magnitude (C0.0), and 27 later ones a class of 0.0: they have no flux. 507 flares have their peak outside start-end as reported, and one (16 March 1995) has no end: it is a moment at its start. HEC lists 161 rows twice; each is kept once. This copy is not refreshed: the list grows by about 3,000 flares a year.",
        credit: "NOAA Space Weather Prediction Center and NCEI, GOES X-ray flare event reports (US government data, no licence stated), as compiled by the HELIO Heliophysics Event Catalogue (HEC), table goes_sxr_flare, Observatoire de Paris mirror https://voparis-helio.obspm.fr/hec/hec_gui.php; HELIO: Bentley et al. (2011), https://doi.org/10.1016/j.asr.2011.02.015.",
        url: "https://voparis-helio.obspm.fr/hec/hec_gui.php",
        files: Files::Kept(include_str!("data/goes_xray_flares.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "dmsp-cusp-crossings-zhu-preprint",
        folder: "Literature/Earth",
        name: "Cusp crossings by DMSP, 1987-2014 (Zhu et al. 2026, preprint)",
        about: "The 48,051 crossings of the ionospheric cusp that Zhu, Michael and Toffoletto found in the precipitating particle spectra of thirteen DMSP satellites (F06 to F18), 12 January 1987 to 29 December 2014, from a preprint (the paper is under review at JGR Space Physics). 42,933 are in the northern hemisphere, 5,118 in the southern. Each event runs from the first to the last cusp spectrum of the pass (2 s to 5.4 min). Attributes: the hemisphere, the satellite, the magnetic latitude and MLT of the equatorward and poleward cusp boundaries and of the crossing's middle, and the number of cusp spectra. The file also matches 74 solar wind and IMF features (from OMNI) to each crossing for the authors' model; they are left out. Five crossings are listed twice: each is kept once. Converted once from the Zenodo file.",
        credit: "Zhu, Michael and Toffoletto (2026), DMSP Cusp Crossing Database (1987-2014) and Trained XGBoost Models for Cusp Boundary Prediction, Zenodo, https://doi.org/10.5281/zenodo.22223901, licence CC-BY-4.0; see Zhu, Michael and Toffoletto (2026), Predicting Ionospheric Cusp Location from Solar Wind: An XGBoost Model Trained on 27 Years of DMSP Data, JGR Space Physics (under review, preprint).",
        url: "https://doi.org/10.5281/zenodo.22223901",
        files: Files::Kept(include_str!(
            "data/zhu_2026_dmsp_cusp_crossings_preprint.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "banded-chorus-min",
        folder: "Literature/Earth",
        name: "Banded chorus with a power gap, Van Allen Probes and Arase, 2013-2018 (Min 2026)",
        about: "The 8,392 banded whistler-mode chorus events, with a power gap between the lower and upper bands, that K. Min listed for a statistical study of the gap and nonlinear Landau damping: 4,060 from Van Allen Probe A, 4,291 from Probe B and 41 from Arase, January 2013 to December 2018. Each event is a burst snapshot of about 6 s. Attributes: the spacecraft, L, MLT, magnetic latitude, the local and equatorial electron cyclotron frequencies (Hz), and the lower-band peak, upper-band peak, gap bottom and gap top as fractions of the equatorial cyclotron frequency. The deposit names the study, \"Observational signature of nonlinear Landau damping associated with power gap generation\", but links no paper yet, so this list is built from the dataset alone. Converted once from the Zenodo file.",
        credit: "Min (2026), Banded chorus event list used for a statistical study \"Observational signature of nonlinear Landau damping associated with power gap generation\", Zenodo, https://doi.org/10.5281/zenodo.20352400, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.20352400",
        files: Files::Kept(include_str!("data/min_2026_banded_chorus.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cassini-enceladus-saturn-interaction-hadid",
        folder: "Literature/Saturn",
        name: "Enceladus-Saturn electrodynamic interaction away from flybys, Cassini, 2005-2017 (Hadid et al. 2026)",
        about: "The 17 non-flyby events in which Cassini saw a signature of the electrodynamic interaction between Enceladus and Saturn, 14 July 2005 to 2 September 2017: Alfvén waves, electron beams or V-shaped auroral hiss on magnetic field lines connected to the moon's orbit, up to 133° of longitude downstream of it. Hadid et al. (2026) use them as evidence of an extended Alfvén wing system. `encounter` is the table's name for the event, when it has one, `rev` Cassini's orbit number. `longitude_separation_deg` is the longitude between Cassini and Enceladus, `latitude_deg` Cassini's latitude, `distance_re` the corresponding arc distance from Enceladus in Enceladus radii. `mean_psd_nt2_hz` is the mean power spectral density of the magnetic fluctuations from 0.1 to 2 Hz; `poynting_flux_w_m2` and `power_gw` (10⁹ W) are those of the Alfvénic perturbations below 0.1 Hz. `alfven_waves`, `pickup_icw` (pick-up ion cyclotron waves), `electron_beam`, `energetic_electron_dropout` and `v_shaped_auroral_hiss` say whether each was seen: yes, no, maybe or no data. The two events of 30 June 2008 have no wave values because the magnetometer data are noisy; the event of 27 November 2016, slightly upstream of the moon and at high latitude, shows no Alfvén waves. The electron spectrometer (CAPS) was off in the events marked no data for `electron_beam`. The flybys of Enceladus are not in this list: the paper refers to Saur et al. (2024) for them. Converted once from Table 1 of the paper.",
        credit: "Hadid, L. Z., Chust, T., Wahlund, J.-E. et al. (2026), Evidence of an Extended Alfvén Wing System at Enceladus: Cassini's Multi-Instrument Observations, JGR Space Physics 131, e2025JA034657, https://doi.org/10.1029/2025JA034657, licence CC-BY-4.0 (Table 1). The electron beams of 2005, 2008 (30 June) and 2010 are also in Rabia et al. (2025), the auroral hiss in Sulaiman et al. (2018).",
        url: "https://doi.org/10.1029/2025JA034657",
        files: Files::Kept(include_str!("data/hadid_2026_enceladus_interaction.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "saturn-skr-low-frequency-extensions-odwyer",
        folder: "Literature/Saturn",
        name: "Low-frequency extensions of Saturn kilometric radiation, Cassini, 2004-2017 (O'Dwyer et al. 2023)",
        about: "The 984 low-frequency extensions (LFEs) of Saturn kilometric radiation that O'Dwyer, Jackman, Domijan, Lamy and Louis selected in Cassini RPWS spectrograms, 24 July 2004 to 14 September 2017: bursts in which the radio emission extends to lower frequencies than usual, a proxy for tail reconnection and magnetospheric compression (Reed et al. 2018). The catalogue draws each LFE as a polygon in time and frequency; each event runs from the polygon's earliest to its latest time, to the second (25 min to 4 days), and `min_frequency_khz` and `max_frequency_khz` are its frequency range. `type` is the catalogue's class, `type_meaning` its definition: standard (479), intermediate extension, an excursion above 40 kHz but below 100 kHz (164), with a data gap (111), sparse emission (99), longer than a planetary rotation (96), and extinction at high frequencies (35). `feature_id` is the polygon's number in the file. Converted once from the Zenodo TFCat file (version 3).",
        credit: "O'Dwyer, Jackman, Domijan, Lamy and Louis (2023), Selection of Low Frequency Extensions of Saturn Kilometric Radiation detected by Cassini/RPWS, Zenodo, https://doi.org/10.5281/zenodo.8074022, licence CC-BY-4.0; see O'Dwyer, Jackman, Domijan and Lamy (2023), Image-Based Classification of Intense Radio Bursts From Spectrograms: An Application to Saturn Kilometric Radiation, JGR Space Physics, https://doi.org/10.1029/2023JA031926.",
        url: "https://doi.org/10.5281/zenodo.8074022",
        files: Files::Kept(include_str!("data/odwyer_2023_skr_lfes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "jupiter-decametric-emissions-nancay-marques",
        folder: "Literature/Jupiter",
        name: "Jupiter decametric radio emissions seen from Nançay, 1990-2015 (Marques et al. 2017)",
        about: "The 11,463 Jupiter decametric (DAM) emissions that Marques, Zarka, Echer, Ryabov, Alves, Denis and Coffre drew by hand in the dynamic spectra of the Nançay Decameter Array (10-40 MHz), in 8,163 daily observation sessions from 18 September 1990 to 31 December 2015. `source_type` is the catalogue's class: Io-A, Io-A', Io-A'', Io-B, Io-B', Io-C, Io-D (emission driven by Io) and non-Io-A to non-Io-D, or undefined (3); `type_code` is its number, and code 8, used once, has no class in the catalogue's notes. `polarization` is the dominant circular polarization (LH or RH), `min_frequency_mhz` and `max_frequency_mhz` the emission's frequency range, `intensity_db` its average intensity above the Galactic background and `opposite_polarization_intensity_db` the same in the other polarization, `points_above_background_percent` and `circular_polarization_percent` (LH positive) as catalogued; `rank` and `observation_rank` are the emission's and its session's numbers. The catalogue gives each emission only clock times: the date is the session's, the day that puts the time nearest Jupiter's meridian transit, and an emission whose end is before its start ends the next day. 607 emissions reach beyond the recorded start or end of their session (298 by at most 5 min, 29 by more than 4 h); `minutes_outside_session` says by how much, and their times are kept as catalogued. The emission polygons are left out. Converted once from the VizieR tables em and obs.",
        credit: "Marques, Zarka, Echer, Ryabov, Alves, Denis and Coffre (2017), Statistical analysis of 26 yr of observations of decametric radio emissions from Jupiter, A&A 604, A17, https://doi.org/10.1051/0004-6361/201630025; VizieR catalogue J/A+A/604/A17 (CDS), terms at https://cds.unistra.fr/vizier-org/licences_vizier.html.",
        url: "https://vizier.cds.unistra.fr/viz-bin/VizieR?-source=J/A+A/604/A17",
        files: Files::Kept(include_str!("data/marques_2017_nancay_jupiter_dam.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "van-allen-probe-a-plasmapause-emfisis",
        folder: "Literature/Earth",
        name: "Outside the plasmasphere, Van Allen Probe A, 2012-2016 (EMFISIS plasmapause list)",
        about: "Van Allen Probe A's passes outside the plasmasphere, orbit by orbit, from the EMFISIS team's plasmapause list: 3,531 orbits, 14 September 2012 to 1 May 2016. Each event runs from the outbound crossing of the plasmasphere's inner edge to the inbound one; `orbit` is the orbit number. The team marks the innermost point where the probe passes out of or into the plasmasphere, mainly where the density from the Waves instrument crosses 100 cm^-3, though the shape of the density curve can override that threshold; where in doubt it errs on the side of keeping only plasmasphere times inside the edge. On 30 orbits the probe never left the plasmasphere: as the team marks them, the event then lasts 2 s around apogee, and `no_exit` says so. Orbits 1158, 2975-2977, 3256-3259, 3287-3288 and 3379 are missing: data gaps hide both half-orbits. Final determination by Craig Kletzing (EMFISIS PI); list maintained by Ivar Christopher. Converted once from the team's file (December 2016).",
        credit: "EMFISIS team (Kletzing, PI; list maintained by Christopher), Van Allen Probes A inner plasmapause list, University of Iowa, https://space.physics.uiowa.edu/emfisis/events/rbsp-a/plasmapause/ (NASA mission data, no licence stated); EMFISIS: Kletzing et al. (2013), Space Sci. Rev. 179, 127, https://doi.org/10.1007/s11214-013-9993-6.",
        url: "https://space.physics.uiowa.edu/emfisis/events/rbsp-a/plasmapause/",
        files: Files::Kept(include_str!("data/emfisis_rbspa_plasmapause.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "van-allen-probe-b-plasmapause-emfisis",
        folder: "Literature/Earth",
        name: "Outside the plasmasphere, Van Allen Probe B, 2012-2016 (EMFISIS plasmapause list)",
        about: "Van Allen Probe B's passes outside the plasmasphere, orbit by orbit, from the EMFISIS team's plasmapause list: 3,500 orbits, 14 September 2012 to 1 May 2016. Each event runs from the outbound crossing of the plasmasphere's inner edge to the inbound one; `orbit` is the orbit number. The team marks the innermost point where the probe passes out of or into the plasmasphere, mainly where the density from the Waves instrument crosses 100 cm^-3, though the shape of the density curve can override that threshold; where in doubt it errs on the side of keeping only plasmasphere times inside the edge. Probe B left the plasmasphere on every orbit listed. Orbits 50, 60-61, 76-77, 1112, 2804-2807, 2966-2970, 3237-3240 and 3495 are missing: data gaps hide both half-orbits. Final determination by Craig Kletzing (EMFISIS PI); list maintained by Ivar Christopher. Converted once from the team's file (December 2016).",
        credit: "EMFISIS team (Kletzing, PI; list maintained by Christopher), Van Allen Probes B inner plasmapause list, University of Iowa, https://space.physics.uiowa.edu/emfisis/events/rbsp-b/plasmapause/ (NASA mission data, no licence stated); EMFISIS: Kletzing et al. (2013), Space Sci. Rev. 179, 127, https://doi.org/10.1007/s11214-013-9993-6.",
        url: "https://space.physics.uiowa.edu/emfisis/events/rbsp-b/plasmapause/",
        files: Files::Kept(include_str!("data/emfisis_rbspb_plasmapause.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "jupiter-magnetopause-all-missions-fuller",
        folder: "Literature/Jupiter",
        name: "Jupiter magnetopause crossings, all missions, 1973-2026 (Fuller et al. 2026)",
        about: "The 1,217 crossings of Jupiter's magnetopause that Fuller, Bagenal, Wilson, Kurth and Hospodarsky compiled from every mission so far: Pioneer 10 and 11, Voyager 1 and 2, Ulysses and Galileo (130, from Collier et al. 2020) and Juno to 5 November 2026 (1,087, from Louis et al., Ranquist et al., Ebert et al., the Waves team and Fuller). Each crossing is a moment, to the minute. Attributes: the spacecraft, its distance from Jupiter `r_rj` and position in JSS coordinates (Rj = 71,492 km), the list the crossing comes from (`source`), and for Juno the region it left and entered (`from`, `to`) and the perijove. The workbook's \"All\" sheet holds 1,648 crossings, 54 fewer than its MP and BS sheets together (55 more Ranquist et al. magnetopause crossings in MP, one Louis et al. crossing fewer); these lists follow the MP and BS sheets. Juno's crossings to June 2022 are also in the Louis et al. (2023) lists. Converted once from the Zenodo workbook.",
        credit: "Fuller, Bagenal, Wilson, Kurth and Hospodarsky (2026), Magnetopause and Bow Shock Boundary Crossings at Jupiter, Zenodo, https://doi.org/10.5281/zenodo.24207956, licence CC-BY-4.0 (October 2026 file); it compiles Collier et al. (2020), https://doi.org/10.1029/2019JE006366, Louis et al. (2023), https://doi.org/10.1029/2022JA031155, Ranquist et al. (2019), https://doi.org/10.1029/2019JA027382, Ebert et al., Hospodarsky et al. (2017), https://doi.org/10.1002/2017GL073177, and the Juno Waves team.",
        url: "https://doi.org/10.5281/zenodo.24207956",
        files: Files::Kept(include_str!("data/fuller_2026_jupiter_magnetopause.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "jupiter-bow-shock-all-missions-fuller",
        folder: "Literature/Jupiter",
        name: "Jupiter bow shock crossings, all missions, 1973-2026 (Fuller et al. 2026)",
        about: "The 485 crossings of Jupiter's bow shock that Fuller, Bagenal, Wilson, Kurth and Hospodarsky compiled from every mission so far: Pioneer 10 and 11, Voyager 1 and 2, Ulysses and Galileo (156, from Collier et al. 2020) and Juno to 4 November 2026 (329). Each crossing is a moment, to the minute. Attributes: the spacecraft, its distance from Jupiter `r_rj` and position in JSS coordinates (Rj = 71,492 km), the list the crossing comes from (`source`), and for Juno the region it left and entered (`from`, `to`) and the perijove. The workbook's \"All\" sheet holds 1,648 crossings, 54 fewer than its MP and BS sheets together (55 more Ranquist et al. magnetopause crossings in MP, one Louis et al. crossing fewer); these lists follow the MP and BS sheets. Juno's crossings to June 2022 are also in the Louis et al. (2023) lists. Converted once from the Zenodo workbook.",
        credit: "Fuller, Bagenal, Wilson, Kurth and Hospodarsky (2026), Magnetopause and Bow Shock Boundary Crossings at Jupiter, Zenodo, https://doi.org/10.5281/zenodo.24207956, licence CC-BY-4.0 (October 2026 file); it compiles Collier et al. (2020), https://doi.org/10.1029/2019JE006366, Louis et al. (2023), https://doi.org/10.1029/2022JA031155, Ranquist et al. (2019), https://doi.org/10.1029/2019JA027382, Ebert et al., Hospodarsky et al. (2017), https://doi.org/10.1002/2017GL073177, and the Juno Waves team.",
        url: "https://doi.org/10.5281/zenodo.24207956",
        files: Files::Kept(include_str!("data/fuller_2026_jupiter_bow_shock.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "steady-magnetospheric-convection-kissinger",
        folder: "Literature/Earth",
        name: "Steady magnetospheric convection events, 1997-2013 (Kissinger et al.)",
        about: "The 3,444 steady magnetospheric convection (SMC) events that Kissinger, McPherron, Hsu and Angelopoulos selected from the auroral electrojet indices, 20 January 1997 to 25 December 2013: periods of steady, enhanced convection without substorm expansions, selected with the criteria of Kissinger et al. (2011, 2012). Each event runs from its start to its end (1.5 to 24.8 h); `duration_h` is its length in hours. The deposit's second file keeps the 314 events of at least 5 hours: `in_5h_list` marks them. One event longer than 5 hours, 5 August 2013 00:38-09:36, is not in that file. Converted once from the Zenodo files.",
        credit: "Kissinger, McPherron, Hsu and Angelopoulos, Dataset of steady magnetospheric convection events in Earth's magnetosphere from 1997 to 2013, Zenodo, https://doi.org/10.5281/zenodo.6147689, licence CC-BY-4.0; see Kissinger et al. (2011), Steady magnetospheric convection and stream interfaces: Relationship over a solar cycle, JGR, https://doi.org/10.1029/2010JA015763, and Kissinger et al. (2012), Diversion of plasma due to high pressure in the inner magnetosphere during steady magnetospheric convection, JGR, https://doi.org/10.1029/2012JA017579.",
        url: "https://doi.org/10.5281/zenodo.6147689",
        files: Files::Kept(include_str!("data/kissinger_smc_events.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sawtooth-events-dimarco",
        folder: "Literature/Earth",
        name: "Magnetospheric sawtooth events, solar cycle 24, 2008-2016 (DiMarco et al. 2026)",
        about: "The 81 magnetospheric sawtooth events of solar cycle 24 that DiMarco, Pulkkinen and Henderson listed, 19 January 2008 to 3 September 2016: series of quasi-periodic particle injections and dipolarizations seen together across many local times, mostly during geomagnetic storms. Each event runs from its first to its last tooth onset. `teeth` is the table's count of teeth, `onsets_listed` the number of onset times it gives (they differ once: 3 February 2008 counts 3 teeth but lists 4 onsets), `start_date` and `end_date` are the table's, and `event` is the row number. The table gives dates for each event's start and end but only clock times for the onsets: each onset takes the event's start date, and a new day each time an onset is earlier than the one before. For two events this runs past the table's end date (15-16 July 2012, 14 onsets, which would end on 17 July; 7 September 2015, whose last onset at 03:05 falls on 8 September): their onset times are kept as listed and flagged. Each tooth onset is a moment in the companion list. Converted once from the paper's supplement (PDF).",
        credit: "DiMarco, Pulkkinen and Henderson (2026), Statistical and temporal characteristics of sawtooth events, Ann. Geophys. 44, 35-46, https://doi.org/10.5194/angeo-44-35-2026, supplement table, licence CC-BY-4.0.",
        url: "https://doi.org/10.5194/angeo-44-35-2026",
        files: Files::Kept(include_str!("data/dimarco_2026_sawtooth_events.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sawtooth-onsets-dimarco",
        folder: "Literature/Earth",
        name: "Tooth onsets of magnetospheric sawtooth events, 2008-2016 (DiMarco et al. 2026)",
        about: "The 314 tooth onsets of the 81 sawtooth events of solar cycle 24 that DiMarco, Pulkkinen and Henderson listed, 2008 to 2016: each onset of a quasi-periodic injection is a moment, `event` is its event's row number in the table (the events are the companion list) and `tooth` its rank in the event. The table gives dates for each event's start and end but only clock times for the onsets: each onset takes the event's start date, and a new day each time an onset is earlier than the one before. For two events this runs past the table's end date (15-16 July 2012, 14 onsets, which would end on 17 July; 7 September 2015, whose last onset at 03:05 falls on 8 September): the 8 onsets past the end date carry `past_end_date`. Converted once from the paper's supplement (PDF).",
        credit: "DiMarco, Pulkkinen and Henderson (2026), Statistical and temporal characteristics of sawtooth events, Ann. Geophys. 44, 35-46, https://doi.org/10.5194/angeo-44-35-2026, supplement table, licence CC-BY-4.0.",
        url: "https://doi.org/10.5194/angeo-44-35-2026",
        files: Files::Kept(include_str!("data/dimarco_2026_sawtooth_onsets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "polar-cap-patches-risrn-lamarche",
        folder: "Literature/Earth",
        name: "Polar cap patches over Resolute Bay, RISR-N, 2009-2024 (Lamarche et al. 2025)",
        about: "The polar cap patches that Lamarche, Zou, Jonah and Perry found with the Ren et al. (2018) algorithm in the whole database of the north face of the Resolute Bay Incoherent Scatter Radar (RISR-N), 26 August 2009 to 13 December 2024: 11,998 patches of enhanced F-region electron density drifting across the polar cap. Each event runs from the patch's start to its end (2 min to 2 h); `peak_time` is its density maximum. `peak_log10_density` is the patch's peak electron density on a log10 scale (9.5 to 12.5; with `avg_ne` around 1e11, the unit is m^-3), and `prominence` its prominence over the background (left out when the file gives infinity, 9 patches). `avg_ne`, `avg_te_k` and `avg_ti_k` are the average electron density and electron and ion temperatures inside the patch, as the file gives them: 84 patches carry negative or unphysically large averages, and 7 none. The file's own description of avg_ne says \"electron temperature\" by mistake. The file holds 12,007 rows: 9 repeat another exactly and are kept once; five patches still appear two or three times with slightly different values (likely overlapping radar runs), and all are kept. The deposit's other product, the Perry and St. Maurice (2018) patch index, is a time series and is left out. Converted once from the Zenodo HDF5 file (version 4).",
        credit: "Lamarche, Zou, Jonah and Perry (2025), Polar Cap Patches Detected with RISR-N, Zenodo, https://doi.org/10.5281/zenodo.15122675, licence CC-BY-4.0; detection algorithm of Ren et al. (2018), JGR, https://doi.org/10.1029/2018JA025621.",
        url: "https://doi.org/10.5281/zenodo.15122675",
        files: Files::Kept(include_str!(
            "data/lamarche_2025_risrn_polar_cap_patches.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "gold-plasma-bubbles-equator-adkins",
        folder: "Literature/Earth/Equatorial plasma bubbles seen by GOLD (Adkins)",
        name: "Equatorial plasma bubble detections at the magnetic equator, GOLD, 2018-2022 (Adkins)",
        about: "The 29,537 detections of equatorial plasma bubbles at the magnetic equator in the night-side far-ultraviolet (135.6 nm) images of NASA's GOLD imager, 5 October 2018 to 1 October 2022, from V. Adkins's detection database (Virginia Tech): depletions of the oxygen airglow along the magnetic equator, in quasi-dipole coordinates. A row is one detection in one pair of GOLD scans, not one bubble: a bubble seen in several image pairs is detected several times, and `track` is its tracking number from one image to the next. Each event runs from the first to the second scan time of the pair, to the minute; when the file gives both scans the same time (about half the rows) it is a moment. `first_scan` and `second_scan` say which hemisphere each scan covered. Attributes: the bubble's quasi-dipole latitude and longitude with its position error, the western and eastern quasi-dipole longitudes of its width at 75% of maximum, the radiance of the ionization anomaly where it is seen and the depletion's summed difference (Rayleighs), the filtered sum, the solar zenith angle, and the drift speed with its uncertainty (m/s; both are 0 when, likely, no drift was measured). The Gaussian fit coefficients and intensity uncertainties are left out. The database names no paper yet, so this list is built from the dataset alone. Converted once from the figshare file EquatorialQD_PB.csv.",
        credit: "Adkins (2023), PB detection database, Virginia Tech, figshare, https://doi.org/10.7294/22148648.v1, licence CC0-1.0 (the related manuscript was not yet published).",
        url: "https://doi.org/10.7294/22148648.v1",
        files: Files::Kept(include_str!("data/adkins_gold_plasma_bubbles_equator.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "gold-plasma-bubbles-north-eia-adkins",
        folder: "Literature/Earth/Equatorial plasma bubbles seen by GOLD (Adkins)",
        name: "Equatorial plasma bubble detections in the northern equatorial ionization anomaly, GOLD, 2018-2022 (Adkins)",
        about: "The 26,714 detections of equatorial plasma bubbles in the northern equatorial ionization anomaly in the night-side far-ultraviolet (135.6 nm) images of NASA's GOLD imager, 5 October 2018 to 1 October 2022, from V. Adkins's detection database (Virginia Tech): depletions of the oxygen airglow along the northern crest of the equatorial ionization anomaly. A row is one detection in one pair of GOLD scans, not one bubble: a bubble seen in several image pairs is detected several times, and `track` is its tracking number from one image to the next. Each event runs from the first to the second scan time of the pair, to the minute; when the file gives both scans the same time (about half the rows) it is a moment. `first_scan` and `second_scan` say which hemisphere each scan covered. Attributes: the bubble's quasi-dipole latitude and longitude with its position error, the western and eastern quasi-dipole longitudes of its width at 75% of maximum, the radiance of the ionization anomaly where it is seen and the depletion's summed difference (Rayleighs), the filtered sum, the solar zenith angle, and the drift speed with its uncertainty (m/s; both are 0 when, likely, no drift was measured). The Gaussian fit coefficients and intensity uncertainties are left out. The database names no paper yet, so this list is built from the dataset alone. Converted once from the figshare file NorthernEIA_PB.csv.",
        credit: "Adkins (2023), PB detection database, Virginia Tech, figshare, https://doi.org/10.7294/22148648.v1, licence CC0-1.0 (the related manuscript was not yet published).",
        url: "https://doi.org/10.7294/22148648.v1",
        files: Files::Kept(include_str!(
            "data/adkins_gold_plasma_bubbles_north_eia.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "gold-plasma-bubbles-south-eia-adkins",
        folder: "Literature/Earth/Equatorial plasma bubbles seen by GOLD (Adkins)",
        name: "Equatorial plasma bubble detections in the southern equatorial ionization anomaly, GOLD, 2018-2022 (Adkins)",
        about: "The 24,913 detections of equatorial plasma bubbles in the southern equatorial ionization anomaly in the night-side far-ultraviolet (135.6 nm) images of NASA's GOLD imager, 5 October 2018 to 1 October 2022, from V. Adkins's detection database (Virginia Tech): depletions of the oxygen airglow along the southern crest of the equatorial ionization anomaly. A row is one detection in one pair of GOLD scans, not one bubble: a bubble seen in several image pairs is detected several times, and `track` is its tracking number from one image to the next. Each event runs from the first to the second scan time of the pair, to the minute; when the file gives both scans the same time (about half the rows) it is a moment. `first_scan` and `second_scan` say which hemisphere each scan covered. Attributes: the bubble's quasi-dipole latitude and longitude with its position error, the western and eastern quasi-dipole longitudes of its width at 75% of maximum, the radiance of the ionization anomaly where it is seen and the depletion's summed difference (Rayleighs), the filtered sum, the solar zenith angle, and the drift speed with its uncertainty (m/s; both are 0 when, likely, no drift was measured). The Gaussian fit coefficients and intensity uncertainties are left out. The database names no paper yet, so this list is built from the dataset alone. Converted once from the figshare file SouthernEIA_PB.csv.",
        credit: "Adkins (2023), PB detection database, Virginia Tech, figshare, https://doi.org/10.7294/22148648.v1, licence CC0-1.0 (the related manuscript was not yet published).",
        url: "https://doi.org/10.7294/22148648.v1",
        files: Files::Kept(include_str!(
            "data/adkins_gold_plasma_bubbles_south_eia.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "ground-level-enhancements-nmdb",
        folder: "Literature/Heliosphere",
        name: "Ground level enhancements of cosmic rays, 1942-2025 (NMDB)",
        about: "The 77 ground level enhancements (GLEs) of the neutron monitor database, from GLE 1 (28 February 1942) to GLE 77 (11 November 2025): solar energetic particle events strong enough for relativistic protons to raise the count rate of ground-based neutron monitors. Each GLE is a moment at its onset; `gle` is its number, `baseline_start_time` and `baseline_end_time` the window NMDB uses for the pre-event baseline (the same moment for the four oldest), and `comment` where the onset time comes from (Cliver et al. 1981, Shea et al. 1995, Gopalswamy et al. 2005, 2012, 2013, 2018, or NMDB data). The onsets and baselines of GLEs 73 to 77 (2021-2025) are preliminary. As read from NMDB's GLE list on 14 December 2026.",
        credit: "Neutron Monitor Database (NMDB), GLE list, https://www.nmdb.eu/nest/gle_list.php (no licence stated; acknowledge NMDB, founded under the European Union's FP7 programme, contract no. 213007); GLE database of the University of Oulu, https://gle.oulu.fi (\"please acknowledge this website\").",
        url: "https://www.nmdb.eu/nest/gle_list.php",
        files: Files::Kept(include_str!("data/nmdb_ground_level_enhancements.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "forbush-decreases-spearhead-dumbovic",
        folder: "Literature/Heliosphere",
        name: "Forbush decreases from flux ropes, Helios to Solar Orbiter, 1975-2024 (SPEARHEAD FDcat, Dumbović et al.)",
        about: "The SPEARHEAD Forbush decrease catalogue (FDcat) of Dumbović, Remeshan, Martinić, Chikunova, Heber, Köberle, Hörlöck, Kühl and Papaioannou: drops of galactic cosmic rays measured inside interplanetary flux ropes, January 1975 to December 2024, each fitted with the ForbMod model. A row of the catalogue is one measurement or fit, not one event: several observers, and three choices of the flux rope's borders (`borders`: optimal, inner, extended, or test for entries an observer flags), can give several entries for the same flux rope. Filter `borders:optimal` for one entry per measured event. The 1,209 entries pair an in situ spacecraft with a cosmic ray detector: Wind with SOHO/EPHIN (544), OMNI with the South Pole neutron monitor (371), Ulysses/KET (147), Helios 1 and 2 (75), Solar Orbiter (55) and MAVEN with MSL/RAD (17). Each entry runs from the start to the end border of the flux rope; `fd_minimum_time` is the time of the decrease's minimum, often before the flux rope's start since the decrease begins at the shock or sheath. Attributes: the entry's id, spacecraft and detector, the heliocentric distance and Carrington position of the measurement, the plasma speed (average, median, spread, at the leading edge, centre and trailing edge, and upstream), the magnetic field (peak, average, median, spread), the observed and best-fit decrease amplitudes (%), the fit's mean square error, the observer's characterisation of the fit, notes (which catalogues list the event: C Cane et al. 1997, B Blanco et al. 2013, BS Bothmer and Schwenn 1998, R Richardson 2014, NC Nieves-Chinchilla et al. 2018, RC Richardson and Cane 2010; CS compound stream; SMFR small flux rope) and the quality index (1 single well-defined event, 2 interaction, 3 bad fit or data gap, 4 small flux rope, 5 exotic). The file holds 1,261 rows; 52 repeat another and are kept once. Converted once from the Zenodo file.",
        credit: "Dumbović, Remeshan, Martinić, Chikunova, Heber, Köberle, Hörlöck, Kühl and Papaioannou (2026), SPEARHEAD Forbush decreases catalogue, Zenodo, https://doi.org/10.5281/zenodo.21277603, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.21277603",
        files: Files::Kept(include_str!(
            "data/dumbovic_spearhead_forbush_decreases.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "rhessi-flares",
        folder: "Literature/Sun",
        name: "Solar flares seen by RHESSI in hard X-rays, 2002-2018 (RHESSI flare list)",
        about: "The 104,036 events of the RHESSI flare list, 12 February 2002 to 30 March 2018, in its final version (generated 14 September 2022 at NASA GSFC). Each event runs from the flare's start to its end in RHESSI's 6-12 keV counts; `peak_time` is the count peak. Attributes: the list's flare number, the duration (s), the peak rate (counts/s, 6-12 keV, with background) and total counts, the highest energy band in which the flare was seen, its position on the disk (arcsec from Sun centre) and the NOAA active region when there is one, and the list's flags (attenuator state, eclipse, SAA, data gaps, decimation, particle events, position quality Pn, data quality Qn...). As the list says, only events with a non-zero position and a highest band other than 3-6 keV are confirmed solar; 621 carry the non-solar flag NS. For the 74 largest flares the count columns overflow and run together in the file: their counts are left out and `overflowed_counts` marks them; their duration is end minus start. The HELIO event catalogue (HEC) copy of this list, table rhessi_hxr_flare, holds 110,849 rows: it is an older version, whose flare numbers match only about 68,000 of these. This list follows NASA's final file. Converted once from that file.",
        credit: "RHESSI flare list, NASA Goddard Space Flight Center, https://hesperia.gsfc.nasa.gov/hessidata/dbase/hessi_flare_list.txt (NASA mission data, no licence stated); RHESSI: Lin et al. (2002), Solar Physics 210, 3, https://doi.org/10.1023/A:1022428818870.",
        url: "https://hesperia.gsfc.nasa.gov/rhessi3/data-access/rhessi-data/flare-list/index.html",
        files: Files::Kept(include_str!("data/rhessi_flares.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "fermi-gbm-flares",
        folder: "Literature/Sun",
        name: "Solar flares seen by Fermi GBM, 2008-2026 (GBM flare list)",
        about: "The 14,384 solar flares of the Fermi Gamma-ray Burst Monitor (GBM) flare list, 2 November 2008 to 13 December 2026, as NASA GSFC generated it on 14 December 2026. The list builds a net solar signal from GBM's sunward and anti-sunward NaI detectors in two energy bands, multiplied by the GOES 0.5-4 Å flux, and keeps the intervals where it exceeds the level of a C2 flare: each event runs from the time the signal rises above that level to the time it falls below it, and `peak_time` is the maximum of the 12-25 keV rate. Attributes: the list's flare name (yymmdd_hhmm), the duration (s), the 12-25 keV peak rate (counts/s) and total counts, the four most sunward NaI detectors at the peak, the Fermi trigger the flare caused if any (2,503 flares), and the RHESSI flare number when RHESSI saw it too (2,976). This copy is not refreshed: the list grows every day. Converted once from the GSFC text file.",
        credit: "Fermi GBM solar flare list, NASA Goddard Space Flight Center, https://hesperia.gsfc.nasa.gov/fermi/gbm/qlook/fermi_gbm_flare_list.txt (NASA mission data, no licence stated); GBM: Meegan et al. (2009), ApJ 702, 791, https://doi.org/10.1088/0004-637X/702/1/791.",
        url: "https://hesperia.gsfc.nasa.gov/fermi_solar/",
        files: Files::Kept(include_str!("data/fermi_gbm_flares.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "rosetta-density-increases-goetz",
        folder: "Literature/Comets",
        name: "Density increases in the plasma around comet 67P, Rosetta, 2015-2016 (Goetz et al. 2026)",
        about: "The 46,941 density increases that Goetz, Doyle-Morgan, Gunell, Krämer, Karlsson, Moeslinger, Simon Wedlund and Volwerk found in the Rosetta plasma density around comet 67P/Churyumov-Gerasimenko, 15 October 2015 to 23 March 2016, and compared with magnetosheath jets at Earth. Each event runs from the enhancement's start to its end, to the second (1 to 93 s); `peak_time` is the density peak. Attributes: the peak's height above the average and its full width at half maximum (s), the average magnetic field (nT) and plasma density (cm^-3) through the event, the peak density (cm^-3), and the times of a magnetic field peak (3,712 events) or dip (1,813) when there is one. 293 events have no field average, and 88 averages above 1,000 nT (up to 27,631 nT) are kept as the file gives them though they are not physical. The file holds 47,063 rows; 122 repeat another and are kept once. The deposit's background, position, ion flux and energy files are left out. Converted once from the Zenodo file long_jet_list_BpeakInWidthPlus6S.txt.",
        credit: "Goetz, Doyle-Morgan, Gunell, Krämer, Karlsson, Moeslinger, Simon Wedlund and Volwerk (2026), Data for \"Density increases in the cometary plasma environment and their relation to magnetosheath jets\", Zenodo, https://doi.org/10.5281/zenodo.19706194, licence CC-BY-4.0; see Goetz et al. (2026), ApJ 1006, https://doi.org/10.3847/1538-4357/ae815a.",
        url: "https://doi.org/10.5281/zenodo.19706194",
        files: Files::Kept(include_str!(
            "data/goetz_2026_rosetta_density_increases.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "ip-shocks-oliveira",
        folder: "Literature/Heliosphere",
        name: "Interplanetary shocks at L1 and their impact on Earth, Wind, ACE and DSCOVR, 1995-2024 (Oliveira)",
        about: "The 650 interplanetary shocks of Oliveira's shock data base, January 1995 to December 2024, seen at L1 by Wind (341), ACE (268) or DSCOVR (41), as `monitor` says. Each event is the shock's arrival at the monitor, to the minute; `ground_onset_time` is the onset of the ground magnetometers' response (24 fall on the next day). Attributes: the shock normal in GSE, the impact angle (between the normal and the Sun-Earth line, 180° for a head-on shock), the normal's angle in the GSE YZ plane and the shock angle θBn (deg), the shock, sound, Alfvén and fast magnetosonic speeds (km/s), the Alfvén and magnetosonic Mach numbers, the upstream and downstream ram pressures (nPa), the density, ram pressure and field compression ratios, IMF Bz upstream and downstream (nT), the monitor's GSE position (RE) at the shock, and the minimum SMR (nT) in the two hours after the impact. The author updates the list once a year. Converted once from the Zenodo file full_shock_list_2024.txt (version of 1 April 2025).",
        credit: "Oliveira (2025), Interplanetary shock data base, Zenodo, https://doi.org/10.5281/zenodo.15121223, licence CC-BY-4.0; see Oliveira (2023), Interplanetary shock data base, Front. Astron. Space Sci. 10, https://doi.org/10.3389/fspas.2023.1240323.",
        url: "https://doi.org/10.5281/zenodo.15121223",
        files: Files::Kept(include_str!("data/oliveira_2025_ip_shocks.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-magnetopause-staples",
        folder: "Literature/Earth",
        name: "THEMIS magnetopause crossings, 2007-2016 (Staples et al. 2020)",
        about: "The 29,141 magnetopause crossings of the five THEMIS probes that Staples, Smith, Forsyth and Rae classified from 2007 to 2016, used to test whether statistical magnetopause models follow sudden magnetospheric compressions; the method is in section 3.1 of Staples et al. (2020). Each event is a crossing, to the second, with the probe (THA 9,490, THB 840, THC 1,372, THD 8,754, THE 8,685) and its GSE and GSM position (RE). This is version 2, from which the repeated records of version 1 were removed. Converted once from the Zenodo file THEMIS_MPcrossings_2007-2016_V2.txt.",
        credit: "Staples, Smith, Forsyth and Rae (2024), THEMIS Magnetopause Crossing Database V2, Zenodo, https://doi.org/10.5281/zenodo.10655312, licence CC-BY-4.0; see Staples, Rae, Forsyth, Smith, Murphy, Raymer, Plaschke, Case, Rodger, Wild, Milan and Imber (2020), Do Statistical Models Capture the Dynamics of the Magnetopause During Sudden Magnetospheric Compressions?, JGR Space Physics 125, e2019JA027289, https://doi.org/10.1029/2019JA027289.",
        url: "https://doi.org/10.5281/zenodo.10655312",
        files: Files::Kept(include_str!("data/staples_2020_themis_magnetopause.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mars-bow-shock-garnier-maven",
        folder: GARNIER_FOLDER,
        name: "Martian bow shock crossings by MAVEN, 2014-2017 (Garnier et al. 2022)",
        about: "The 3,837 bow shock crossings by MAVEN, 12 November 2014 to 3 April 2017, published by Fang et al. (2017) and Gruesbeck et al. (2018), that Garnier et al. used to rank the drivers of the Martian bow shock's location. Each event is a crossing, to the second. `terminator_altitude_km` is the crossing extrapolated to the terminator (RTD), the distance the authors model against crustal fields, solar wind and EUV; the record gives no unit, and its values read as km. Converted once from the Zenodo file Data_MAVEN.txt.",
        credit: GARNIER,
        url: "https://doi.org/10.5281/zenodo.6240624",
        files: Files::Kept(include_str!("data/garnier_2022_mars_bow_shock_maven.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mars-bow-shock-garnier-mex",
        folder: GARNIER_FOLDER,
        name: "Martian bow shock crossings by Mars Express, 2004-2015 (Garnier et al. 2022)",
        about: "The 11,820 bow shock crossings by Mars Express, 17 April 2004 to 23 May 2015, published by Hall et al. (2016) and Sánchez-Cano et al. (2019), that Garnier et al. used to rank the drivers of the Martian bow shock's location. Each event is a crossing, to the second. `terminator_altitude_km` is the crossing extrapolated to the terminator (RTD), the distance the authors model against crustal fields, solar wind and EUV; the record gives no unit, and its values (88 to 7,913) read as km. Converted once from the Zenodo file Data_MEX.txt.",
        credit: GARNIER,
        url: "https://doi.org/10.5281/zenodo.6240624",
        files: Files::Kept(include_str!("data/garnier_2022_mars_bow_shock_mex.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mars-bow-shock-garnier-mgs",
        folder: GARNIER_FOLDER,
        name: "Martian bow shock crossings by Mars Global Surveyor, 1997-1998 (Garnier et al. 2022)",
        about: "The 544 bow shock crossings by Mars Global Surveyor, 15 September 1997 to 13 September 1998, in the data set of Garnier et al., who used MAVEN and Mars Express crossings to rank the drivers of the Martian bow shock's location. The record does not say who found these crossings. `terminator_altitude_km` is the crossing extrapolated to the terminator (RTD), the distance the authors model against crustal fields, solar wind and EUV; the record gives no unit, and its values read as km. Converted once from the Zenodo file Data_MGS.txt.",
        credit: GARNIER,
        url: "https://doi.org/10.5281/zenodo.6240624",
        files: Files::Kept(include_str!("data/garnier_2022_mars_bow_shock_mgs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "omega-bands-partamies",
        folder: "Literature/Earth",
        name: "Auroral omega bands over Fennoscandian Lapland, 1997-2007 (Partamies et al. 2017)",
        about: "The omega-like auroral structures that Partamies, Weygand and Juusola found in the MIRACLE all-sky cameras, 1997 to 2007: 438 rows, of which one repeats another and is kept once, so 437 events. Each event runs from the omega's start to its end, to the minute, and `peak_time` is when its form was clearest; an event whose end is before its start runs over midnight. Several omegas that end together are on separate rows, one per peak. Five peaks fall outside their event, as in the file. `quality` is the file's flag, 0 to 5; the paper's main analysis uses those above 0. `omegas` is the number of omegas with that peak, and `station` the camera: ABK, KEV, KIL, MUO or SOD. Converted once from the Zenodo file Omega_bands_list_1996-2007.txt.",
        credit: "Partamies, Weygand and Juusola (2021), List of events for the paper \"Statistical study of auroral omega bands\", Zenodo, https://doi.org/10.5281/zenodo.4541669, licence CC-BY-4.0; see Partamies, Weygand and Juusola (2017), Statistical study of auroral omega bands, Ann. Geophys. 35, 1069-1083, https://doi.org/10.5194/angeo-35-1069-2017.",
        url: "https://doi.org/10.5281/zenodo.4541669",
        files: Files::Kept(include_str!("data/partamies_2017_omega_bands.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cluster-slams-bergman",
        folder: SLAMS_FOLDER,
        name: "Short large-amplitude magnetic structures (SLAMS) in Earth's foreshock, Cluster 1, 2002-2012 (Bergman et al. 2025)",
        about: "The 1,736 SLAMS that Bergman, Karlsson, Wong Chan and Trollvik found in Cluster 1 data in the foreshock, 5 January 2002 to 19 May 2012, more than a minute from a bow shock crossing. Each event runs from the SLAMS's start to its end, the full width at half maximum of the magnetic field, to the hundredth of a second; `peak_time` is the field maximum. Attributes: the amplitude, the maximum minus the background (nT), the background, the median field over a 2 min sliding window at the maximum (nT), the width (s), and the GSE position (RE). SLAMS are structures at least twice the background field, found by an automated search and then checked by hand to remove bow shock oscillations and other false detections. Converted once from the Zenodo file SLAMS_database_Cluster_sc1_2002-2012.txt.",
        credit: SLAMS,
        url: "https://doi.org/10.5281/zenodo.21915347",
        files: Files::Kept(include_str!("data/bergman_2025_cluster_slams.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cluster-slams-near-bow-shock-bergman",
        folder: SLAMS_FOLDER,
        name: "SLAMS within a minute of the bow shock, Cluster 1, 2002-2012 (Bergman et al. 2025)",
        about: "The 752 SLAMS that Bergman, Karlsson, Wong Chan and Trollvik found less than a minute from a bow shock crossing, 12 January 2002 to 7 June 2012, kept apart from their main list. Each event runs from the SLAMS's start to its end, the full width at half maximum of the magnetic field, to the hundredth of a second; `peak_time` is the field maximum. Attributes: the amplitude, the maximum minus the background (nT), the background, the median field over a 2 min sliding window at the maximum (nT), the width (s), and the GSE position (RE). SLAMS are structures at least twice the background field, found by an automated search and then checked by hand to remove bow shock oscillations and other false detections. Converted once from the Zenodo file SLAMS_database_Cluster_sc1_2002-2012_1min_from_BS.txt.",
        credit: SLAMS,
        url: "https://doi.org/10.5281/zenodo.21915347",
        files: Files::Kept(include_str!(
            "data/bergman_2025_cluster_slams_near_bow_shock.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-edrs-lenouvel",
        folder: "Literature/Earth",
        name: "Electron diffusion regions seen by MMS, 2015-2017 (Lenouvel et al.)",
        about: "72 electron diffusion regions (EDRs) of magnetic reconnection seen by MMS in its phases 1a and 1b, 8 September 2015 to 27 January 2017. Lenouvel, Génot and Garnier found 36 with two machine learning algorithms (19 published in Lenouvel et al. 2021, 17 unpublished) and added those reported elsewhere (20 from Webster et al. 2018, and others). Each event is the EDR's time, to the millisecond; `spacecraft` is the MMS probe that saw it (others may see it at slightly different times) and `reference` the paper that reports it. Converted once from the Zenodo file EDR_list_MMS.txt.",
        credit: "Lenouvel, Génot and Garnier (2023), List of Electron Diffusion Regions (EDR) observed by NASA/MMS, Zenodo, https://doi.org/10.5281/zenodo.8319481, licence CC-BY-4.0; see Lenouvel, Génot, Garnier, Toledo-Redondo, Lavraud, Aunai, Nguyen, Gershman, Ergun, Lindqvist, Giles and Burch (2021), Identification of Electron Diffusion Regions with a Machine Learning Approach on MMS Data at the Earth's Magnetopause, Earth and Space Science 8, e2020EA001530, https://doi.org/10.1029/2020EA001530.",
        url: "https://doi.org/10.5281/zenodo.8319481",
        files: Files::Kept(include_str!("data/lenouvel_2023_mms_edrs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "maven-unstable-icb-halekas",
        folder: "Literature/Mars",
        name: "Unstable ion composition boundary layer crossings at Mars, MAVEN, 2014-2018 (Halekas et al. 2019)",
        about: "The 978 crossings of an unstable ion composition boundary layer that Halekas found in MAVEN data, 27 November 2014 to 27 January 2018. Each event is a crossing, to the second. `class` is snowplow (312), where parcels of low-energy escaping heavy ions are interspersed with more energetic magnetosheath plasma; plume (187), where the escaping heavy ions are more energetic and beam-like; or unclassified (479). Converted once from the Zenodo file unstable_icb_events.txt.",
        credit: "Halekas (2019), Unstable Ion Composition Boundary Layer Crossings, Zenodo, https://doi.org/10.5281/zenodo.3381406, licence CC-BY-4.0; see Halekas, Ruhunusiri, McFadden, Espley and DiBraccio (2019), Ion Composition Boundary Layer Instabilities at Mars, GRL 46, 10303-10312, https://doi.org/10.1029/2019GL084779.",
        url: "https://doi.org/10.5281/zenodo.3381406",
        files: Files::Kept(include_str!("data/halekas_2019_maven_unstable_icb.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "juno-waves-emissions-boudouma",
        folder: "Literature/Jupiter",
        name: "Jupiter radio emissions identified in Juno/Waves data, 2016-2023 (Boudouma et al., version 2.1)",
        about: "The 10,485 radio features that Boudouma, Prangé, Louis, Zarka and Cecconi outlined in Juno/Waves dynamic spectra, 9 April 2016 to 24 January 2023. The catalogue draws each feature as a polygon in time and frequency; each event runs from the polygon's earliest to its latest time, to the second, and `min_frequency_khz` and `max_frequency_khz` are its frequency range. `type` is the catalogue's code and `type_meaning` its definition: nKOM (2,999), quasi-periodic bursts QP (2,418), narrowband low-frequency emissions nLF and its types a and b, decametric emissions induced by Io, Europa and Ganymede by source A to D (IoD 507, IoC 404...), radio source regions SRC (84), and a question mark when the identification is unsure. 59 features mark anomalies and 47 perijove calibrations, as in the catalogue. 142 features carry a code the catalogue does not define (A 44, bKOM 20, bKOM? 68, and single typos such as qp or nLK): their `type_meaning` is empty. `feature_id` is the polygon's year file and number. Converted once from the yearly MASER TFCat files.",
        credit: "Boudouma, Prangé, Louis, Zarka and Cecconi (2025), Catalogue of Jupiter radio emissions identified in the Juno/Waves observations (Version 2.1), PADC/MASER, https://doi.org/10.25935/xgw2-an52, licence CC-BY-4.0; see Louis, Zarka, Dabidin, Lampson, Magalhães, Boudouma, Marques and Cecconi (2021), Latitudinal Beaming of Jupiter's Radio Emissions From Juno/Waves Flux Density Measurements, JGR Space Physics 126, e2021JA029435, https://doi.org/10.1029/2021JA029435.",
        url: "https://doi.org/10.25935/xgw2-an52",
        files: Files::Kept(include_str!("data/boudouma_2025_juno_waves_emissions.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "solo-rpw-type-iii-pesini",
        folder: "Literature/Sun",
        name: "Type III solar radio bursts seen by Solar Orbiter RPW, 2020-2025 (Pesini et al., Solar Radio Burst Tracker)",
        about: "The 15,934 type III radio bursts that volunteers of the Solar Radio Burst Tracker campaign on Zooniverse outlined in 13,647 Solar Orbiter RPW (HFR and TNR) dynamic spectra, 26 February 2020 to 5 March 2025, validated by Pesini et al. Each burst is a polygon in time and frequency; each event runs from the polygon's earliest to its latest time, to the second, and `min_frequency_mhz` and `max_frequency_mhz` are its frequency range. `uncertainty`, 0 to 1, combines how many volunteers agreed on the burst and whether the peak's frequency drift is that of a type III: 7,837 bursts are below 0.25, 7,936 between 0.25 and 0.5, 161 above. `feature_id` is the burst's monthly file and number; the line each feature also draws along the peak is left out. Converted once from the monthly MASER TFCat files.",
        credit: "Pesini, Vecchio, Bonnin, Maksimovic, Louis, Musset, Kruk, Klein Wolt, Krupar and Falcke (2025), Catalogue of Solar Type-III radio bursts identified in the Solar Orbiter/RPW observations, PADC/MASER, https://doi.org/10.25935/bync-2m17, licence CC-BY-4.0; see Pesini et al., submitted to A&A.",
        url: "https://doi.org/10.25935/bync-2m17",
        files: Files::Kept(include_str!("data/pesini_2025_solo_rpw_type_iii.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "saturn-narrowband-5khz-wu",
        folder: "Literature/Saturn",
        name: "Saturn 5 kHz narrowband emissions seen by Cassini, 2005-2017 (Wu et al. 2021)",
        about: "The 2,166 5 kHz narrowband emissions, 6 May 2005 to 12 September 2017. Each event runs from the emission's start to its end, to the minute, as Wu et al. picked them in Cassini RPWS/HFR data to study where narrowband emissions are seen and how they are polarised. `mode` is the radio wave propagation mode: L-O (2,076) or Z (90). Converted once from the MASER file NB5_list.txt.",
        credit: "Wu, Ye, Fischer, Wang, Long, Menietti, Cecconi and Kurth (2021), Statistical Study of Spatial Distribution and Polarization for Saturn Narrowband Emissions. Supplementary material: Event catalogue, PADC/MASER, https://doi.org/10.25935/zmmz-ca38, licence CC-BY-4.0; see Wu et al. (2021), Statistical Study on Spatial Distribution and Polarization of Saturn Narrowband Emissions, ApJ 918, 64, https://doi.org/10.3847/1538-4357/ac0af1.",
        url: "https://doi.org/10.25935/zmmz-ca38",
        files: Files::Kept(include_str!("data/wu_2021_saturn_narrowband_5khz.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "saturn-narrowband-20khz-wu",
        folder: "Literature/Saturn",
        name: "Saturn 20 kHz narrowband emissions seen by Cassini, 2005-2017 (Wu et al. 2021)",
        about: "The 1,159 20 kHz narrowband emissions, 7 June 2005 to 9 September 2017. Each event runs from the emission's start to its end, to the minute, as Wu et al. picked them in Cassini RPWS/HFR data to study where narrowband emissions are seen and how they are polarised. `mode` is the radio wave propagation mode: L-O (1,136) or Z (23). Converted once from the MASER file NB20_list.txt.",
        credit: "Wu, Ye, Fischer, Wang, Long, Menietti, Cecconi and Kurth (2021), Statistical Study of Spatial Distribution and Polarization for Saturn Narrowband Emissions. Supplementary material: Event catalogue, PADC/MASER, https://doi.org/10.25935/zmmz-ca38, licence CC-BY-4.0; see Wu et al. (2021), Statistical Study on Spatial Distribution and Polarization of Saturn Narrowband Emissions, ApJ 918, 64, https://doi.org/10.3847/1538-4357/ac0af1.",
        url: "https://doi.org/10.25935/zmmz-ca38",
        files: Files::Kept(include_str!("data/wu_2021_saturn_narrowband_20khz.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "norp-bursts-white",
        folder: "Literature/Sun",
        name: "Solar microwave bursts seen by the Nobeyama Radio Polarimeters, 1988-2025 (White)",
        about: "The 4,239 solar radio bursts that White found in the light curves of the Nobeyama Radio Polarimeters (NoRP) at 1, 2, 3.75, 9.4, 17 and 35 GHz, 15 January 1988 to 31 December 2025, during the Japanese day (about 20 to 09 UT). Each event runs from the burst's start to its end, to the second, and `peak_time` is its maximum; the file gives each time on the day of the maximum, so a start after the maximum is on the day before and an end before it on the day after (124 bursts cross 00 UT). Attributes: the list's event id (the day and minute of the maximum), the peak flux at each frequency (sfu; 0 as the file gives it), the associated GOES soft X-ray flare class when there is one (3,269) and the highest RHESSI hard X-ray band (keV) in which the flare was seen (1,058, until 2018). Converted once from the Zenodo file myNoRP_Event_List_1988-2025.csv.",
        credit: "White (2026), Nobeyama Radio Polarimeter (NoRP) Solar Radio Burst List 1988-2025, Zenodo, https://doi.org/10.5281/zenodo.21300266, licence CC-BY-4.0; NoRP: Shimojo and Iwai (2023), Over seven decades of solar microwave data obtained with Toyokawa and Nobeyama Radio Polarimeters, Geoscience Data Journal 10, 114-129, https://doi.org/10.1002/gdj3.165.",
        url: "https://doi.org/10.5281/zenodo.21300266",
        files: Files::Kept(include_str!("data/white_2026_norp_bursts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "messenger-crossings-hollman",
        folder: "Literature/Mercury",
        name: "MESSENGER bow shock and magnetopause crossings by a random forest classifier, 2011-2015 (Hollman et al. 2026)",
        about: "The 31,408 bow shock and magnetopause crossings that Hollman, Jackman, Domijan, Bowers, Walker, Rutala and Fogg labelled in MESSENGER magnetometer data in orbit around Mercury, 23 March 2011 to 30 April 2015, with a random forest region classifier (accuracy above 98%) trained on Philpott et al.'s (2020) crossing intervals and then post-processed. Each event is a crossing, to the tenth of a second. `label` is the boundary and the direction: BS_IN, solar wind to magnetosheath (9,998), BS_OUT (9,991), MP_IN, magnetosheath to magnetosphere (5,718), MP_OUT (5,696), and 5 transitions the authors mark UNPHYSICAL; `trajectory` is whether the spacecraft moved inwards or outwards with respect to the boundary's normal. The deposit's raw classifier output and prepared data are left out. Converted once from the Zenodo file hollman_2026_crossing_list.csv.",
        credit: "Hollman, Jackman, Domijan, Bowers, Walker, Rutala and Fogg (2026), MESSENGER Magnetospheric Boundary Crossings, Zenodo, https://doi.org/10.5281/zenodo.21392216, licence CC-BY-SA-4.0; see Hollman et al. (2026), Identifying MESSENGER Magnetospheric Boundary Crossings Using a Random Forest Region Classifier, JGR Machine Learning and Computation 3, e2025JH000921, https://doi.org/10.1029/2025JH000921.",
        url: "https://doi.org/10.5281/zenodo.21392216",
        files: Files::Kept(include_str!("data/hollman_2026_messenger_crossings.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mercury-substorms-cushen",
        folder: "Literature/Mercury",
        name: "Substorm onsets in Mercury's magnetotail, MESSENGER, 2011-2015 (Cushen et al. 2026, preprint)",
        about: "The 524 substorm onsets that Cushen found in MESSENGER magnetometer data on 371 orbits, 20 April 2011 to 29 April 2015, to locate where substorm reconnection starts in Mercury's magnetotail. Each event runs from the approximate start of the substorm to its end, to the millisecond, and `peak_loading_time` is the peak of the tail's loading. `event_type` is how the onset shows: ramp (255) or trough (161); 108 events are typed n, which the record does not define. `orbit` is MESSENGER's orbit number. For 163 trough events the file also gives the `lobe` (south 122, north 41) and whether a Bz recovery is seen, with its start, stop when given, and duration (s). Converted once from the Zenodo file ramp_trough_event_list.json.",
        credit: "Cushen (2026), Mercury substorm event list: ramp and trough observations, Zenodo, https://doi.org/10.5281/zenodo.23890550, licence CC-BY-4.0; see Cushen, Jia, Slavin, Sun and Bowers (2026), Locating substorm reconnection at Mercury, preprint, Research Square, https://doi.org/10.21203/rs.3.rs-12036177/v1.",
        url: "https://doi.org/10.5281/zenodo.23890550",
        files: Files::Kept(include_str!("data/cushen_2026_mercury_substorms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "maven-shocks-fruchtman",
        folder: "Literature/Mars",
        name: "Martian bow shock crossings with their shock parameters, MAVEN, 2014-2019 (Fruchtman et al. 2023)",
        about: "The 3,845 bow shock crossings that Fruchtman, Halekas, Gruesbeck, Mitchell and Mazelle identified automatically in MAVEN data, 15 November 2014 to 15 November 2019, to study how the shock's structure varies with season and Mach number. Each event is a crossing, to the second. Attributes, as the file names them with their unit: the start and end of the upstream and downstream intervals the averages are taken over, the solar longitude Ls, the MSO position and geographic latitude and longitude, the distance to the Sun over its mean, the upstream ion and electron densities and temperatures, the downstream and upstream (fine and coarse) ion velocities, the upstream and downstream fields (fitted, measured, maximum and spread), the shock normal and the normal of the closest point of the Trotignon et al. (2006) conic, the Alfvén and sound speeds, θBn, the fast magnetosonic Mach number, the betas, the critical Mach number, the four parameters m0 to m3 of the hyperbolic tangent fitted to the field profile, and the authors' comment when they kept a measured value over a fitted one (223). Converted once from the Zenodo file shockdataExpandedFormatted.csv.",
        credit: "Fruchtman (2023), MAVEN Shock Crossing data, Zenodo, https://doi.org/10.5281/zenodo.8161688, licence CC-BY-4.0; see Fruchtman, Halekas, Gruesbeck, Mitchell and Mazelle (2023), Seasonal and Mach Number Variation of the Martian Bow Shock Structure, JGR Space Physics 128, e2023JA031759, https://doi.org/10.1029/2023JA031759.",
        url: "https://doi.org/10.5281/zenodo.8161688",
        files: Files::Kept(include_str!("data/fruchtman_2023_maven_shocks.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-solo-hss-jegadeeshbabu",
        folder: "Literature/Heliosphere",
        name: "High-speed solar wind streams at Parker Solar Probe and Solar Orbiter, 2018-2025 (Jegadeeshbabu and Heinemann)",
        about: "The 115 high-speed streams that Jegadeeshbabu and Heinemann identified in PSP (51) and Solar Orbiter (64) plasma and field data, 16 November 2018 to 23 December 2025, with the coronal holes they come from. Each event is the time of the stream's peak radial speed, the maximum after the density peak, to the second. Attributes: the event id, Carrington rotation and stream number, the peak speed and its Carrington longitude, the speed, proton density, temperature and field strength averaged over ±3° of Carrington longitude around the peak with their standard deviations, the spacecraft's distance to the Sun (au), the source's Carrington longitude and time, the coronal hole's area and its uncertainties (the record gives no unit), and whether the coronal hole is seen from both spacecraft or polar. Converted once from the Zenodo file High_Speed_Streams_from_PSP_and_SO_catalog.csv.",
        credit: "Jegadeeshbabu and Heinemann (2026), List of High Speed Stream events identified from Parker Solar Probe and Solar Orbiter, Zenodo, https://doi.org/10.5281/zenodo.24166376, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.24166376",
        files: Files::Kept(include_str!("data/jegadeeshbabu_2026_psp_solo_hss.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mex-heavy-pickup-ions-dong",
        folder: "Literature/Mars",
        name: "Heavy pickup ions seen by Mars Express, with MAVEN's upstream conditions, 2014-2022 (Dong et al. 2025)",
        about: "The 1,507 detections of heavy pickup ions by the Mars Express Ion Mass Analyzer (IMA), 30 November 2014 to 8 January 2022, that Dong, Ramstad, Davis, Holmström, Brain, Espley and Curry used to derive the interplanetary magnetic field from Mars Express alone. Each event is a detection, to the minute. Attributes: the Mars Express orbit and IMA scan, the pickup ions' normalised flux direction (MSO) and energy (eV), the spacecraft's MSO position (km), and the simultaneous IMF (MSO, nT) and solar wind speed (km/s) measured by MAVEN, with the solar wind speed IMA measured when there is one (the file's 0 for the other 670 is left out). Converted once from the Zenodo file MEX_HPUI_detections.csv.",
        credit: "Dong, Ramstad, Davis, Holmström, Brain, Espley and Curry (2025), Mars Express heavy pickup ion detections, Zenodo, https://doi.org/10.5281/zenodo.15485195, licence CC-BY-4.0; see Dong et al. (2025), Deriving IMF Properties From Mars Express Heavy Pickup Ion Measurements, GRL 52, e2025GL114745, https://doi.org/10.1029/2025GL114745.",
        url: "https://doi.org/10.5281/zenodo.15485195",
        files: Files::Kept(include_str!("data/dong_2025_mex_heavy_pickup_ions.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "soler-sep",
        folder: SOLER_FOLDER,
        name: "Multi-spacecraft solar energetic particle events, 2020-2023 (SOLER)",
        about: "The large solar energetic particle (SEP) events of solar cycle 25, with protons above 25 MeV, that the SOLER project measured at five places: Solar Orbiter, PSP, STEREO-A, L1 (SOHO and Wind) and BepiColombo. The catalogue has a row for each of its 98 events at each of the five; the 291 rows where the spacecraft saw an onset or a peak are kept as events (L1 80, STEREO-A 74, Solar Orbiter 63, PSP 50, BepiColombo 24), 29 November 2020 to 1 January 2024, and the 199 where it saw neither are left out. Each event runs from the earliest onset to the latest peak among three channels: 25 MeV protons (p25mev), 100 keV electrons (e100kev) and 1 MeV electrons (e1mev). For each channel: the PyOnset onset time with its 95% bounds and settings, the background interval, the peak time and flux with the averaging and the telescope sector used, a `<=` or `>=` prefix when the time or flux is a limit, the inferred injection time at the Sun with the path length (au) and the solar wind speed used. Attributes also give the spacecraft's distance (au) and Carrington position, the flare (time, position, GOES class, comment), the type II bursts (who saw them, decametric and metric times as the file gives them, frequency ranges, imaging) and the authors' comments. Each date and its time are joined into one time. `sep_idx`, `flare_idx` and `cme_idx` link the three SOLER catalogues to one another. Converted once from SOLER_SEP_catalogue.csv in the Zenodo archive, version 0.5.",
        credit: SOLER,
        url: "https://doi.org/10.5281/zenodo.21370767",
        files: Files::Kept(include_str!("data/soler_sep_events.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "soler-flares",
        folder: SOLER_FOLDER,
        name: "Solar flares above M5, cycle 25, seen by GOES or STIX, 2021-2024 (SOLER)",
        about: "The 367 flares above class M5 in solar cycle 25, 3 July 2021 to 30 December 2024, seen by GOES (116), Solar Orbiter STIX (147) or both (104). Each event runs from the flare's start to its end as seen from 1 au, from GOES when it saw the flare (220) and STIX otherwise (147), as `times_from` says; STIX is closer to the Sun, and its times at 1 au are its own shifted by the light travel time. Attributes: every start, peak and end time at the observer, at 1 au and at the Sun for both instruments, the GOES class and the class estimated from STIX, the Heliographic Stonyhurst position and distance (au) each saw, the active region, a link to the interplanetary radio burst plot, and the decametric type II burst (start and end as HH:MM, frequency range) with a radio comment. `sep_idx`, `flare_idx` and `cme_idx` link the three SOLER catalogues to one another. Converted once from SOLER_Flare_catalogue.csv in the Zenodo archive, version 0.5.",
        credit: SOLER,
        url: "https://doi.org/10.5281/zenodo.21370767",
        files: Files::Kept(include_str!("data/soler_flares.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "soler-cmes",
        folder: SOLER_FOLDER,
        name: "Fast coronal mass ejections above 1000 km/s, 2021-2024 (SOLER)",
        about: "The 231 CMEs faster than 1000 km/s, 13 July 2021 to 24 December 2024, that SOLER took from the SOHO/LASCO CME lists. Each event is the CME's first appearance in LASCO, to the second; `start_1au_time` and `start_sun_time` shift it to 1 au and to the Sun. Attributes: the central position angle (Halo for a halo CME) and angular width (deg), the speed (km/s), the acceleration (m/s²), the mass (g) and kinetic energy (erg), the associated flare's GOES class or the class estimated from STIX, and the decametric type II burst's start, end and frequency range with a radio comment. The file marks uncertain values with a star: `acceleration_uncertain` (75) and `mass_uncertain` (84, for the mass and the energy) keep that mark, and the values are kept without it. `sep_idx`, `flare_idx` and `cme_idx` link the three SOLER catalogues to one another. Converted once from SOLER_CME_catalogue.csv in the Zenodo archive, version 0.5.",
        credit: SOLER,
        url: "https://doi.org/10.5281/zenodo.21370767",
        files: Files::Kept(include_str!("data/soler_cmes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "cme-arrivals-nedal",
        folder: "Literature/Heliosphere",
        name: "CMEs and their in-situ arrivals near Earth, at STEREO and at Solar Orbiter, 1996-2026 (Nedal et al.)",
        about: "The 1,684 links between a LASCO CME and its arrival at a spacecraft that Nedal, Shalaby, Mahrous, Long, Cuddy and Gallagher catalogued, arrivals from 23 December 1996 to 17 September 2026: near Earth (OMNI, 910), STEREO-A (487), STEREO-B (132) and Solar Orbiter (155). Every link published by Richardson and Cane (414), DONKI (831) or the CCMC Scoreboard (43) is adopted, and a drag-based matcher adds graded links where no list gives one (396). `catalogue_tier` is main (1,576 links at 1,336 arrivals) or no signature (108 listed arrivals without an in-situ signature, which the authors leave out of their counts). Each event runs from the observed arrival (the shock, else a listed leading edge, else the start of the magnetic obstacle) to the end of the ICME's magnetic obstacle; 655 links have no obstacle end and are an instant. Near Earth the times are OMNI's, at the bow shock nose; `arrival_time_l1` is the arrival at the monitor. Several CMEs can be linked to one arrival: they share `icme_id`, and `cme_role` says which is primary; statistics of in-situ parameters should count each arrival once, through its primary CME. The 200 attributes are the table's columns, named in lower case with their unit: the CME (CDAW and DONKI parameters, height-time fits), the drag model's inputs and forecast, the spacecraft's position, the arrival, shock, sheath and magnetic obstacle parameters, the transit times, the arrival other catalogues report (Richardson and Cane, ICMECAT, Nieves-Chinchilla, CfA, DONKI, CCMC) and the official forecasts' errors. The column of figure paths is left out. Converted once from cme_icme_pair_table.csv in the Zenodo archive, version 1.0 (data cut-off 27 September 2026).",
        credit: "Nedal, Shalaby, Mahrous, Long, Cuddy and Gallagher (2026), A Catalogue of Coronal Mass Ejections and Their In-Situ Arrivals at Earth, STEREO and Solar Orbiter, 1996-2026, version 1.0, Zenodo, https://doi.org/10.5281/zenodo.23785168, licence CC-BY-4.0; see Nedal, Shalaby, Mahrous, Long and Gallagher, Advances in Space Research (submitted). The catalogue republishes links and forecasts from Richardson and Cane, DONKI and the CCMC Scoreboard: follow each source's terms and cite the list named in `association_source` and `named_by`.",
        url: "https://doi.org/10.5281/zenodo.23785168",
        files: Files::Kept(include_str!("data/nedal_2026_cme_arrivals.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "rbsp-plumes-hartley",
        folder: "Literature/Earth",
        name: "Plasmaspheric plumes crossed by the Van Allen Probes, 2012-2019 (Hartley)",
        about: "The 1,740 plasmaspheric plume density structures that Hartley identified in Van Allen Probes data, 17 September 2012 to 7 October 2019: 1,075 crossed by probe A and 665 by probe B, as `probe` says. Each event runs from the boundary where the spacecraft enters the plume to the one where it leaves it, to the millisecond. Converted once from the files rbsp-a_plume_list.txt and rbsp-b_plume_list.txt of the Iowa Research Online deposit.",
        credit: "Hartley (2022), List of Plasmaspheric Plumes from Van Allen Probes (RBSP), University of Iowa, https://doi.org/10.25820/data.006173, licence ODC-By-1.0.",
        url: "https://doi.org/10.25820/data.006173",
        files: Files::Kept(include_str!("data/hartley_2022_rbsp_plumes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "ribbondb-kazachenko",
        folder: "Literature/Sun",
        name: "Flare ribbons and their reconnection flux, SDO, C1 and above, 2010-2016 (RibbonDB, Kazachenko et al. 2017)",
        about: "The 3,135 flares of class C1 and above, 12 June 2010 to 17 April 2016, whose ribbons Kazachenko, Lynch, Welsch and Sun measured in SDO/AIA 1600 Å images, with the magnetic flux they swept from SDO/HMI magnetograms. Each event runs from the GOES start of the flare to its end, to the minute, and `peak_time` is the GOES peak. Attributes: the database key (date, time, active region and class), the GOES peak flux (W/m²), the flare's latitude and longitude, the NOAA active region, the active region's unsigned flux and area, the ribbons' reconnection flux and area with their uncertainties (Mx, cm²), and the ribbons' share of the region's flux and area (%). The file holds 3,137 rows; two repeat another flare and are kept once. Converted once from ribbondb_v1.0.csv.",
        credit: "Kazachenko, Lynch, Welsch and Sun (2017), RibbonDB v1.0, http://solarmuri.ssl.berkeley.edu/~kazachenko/RibbonDB/, no licence stated, cite the paper: A Database of Flare Ribbon Properties from the Solar Dynamics Observatory. I. Reconnection Flux, ApJ 845, 49, https://doi.org/10.3847/1538-4357/aa7ed6. In case of doubt, ask the authors.",
        url: "http://solarmuri.ssl.berkeley.edu/~kazachenko/RibbonDB/",
        files: Files::Kept(include_str!("data/kazachenko_2017_ribbondb.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "aia-filament-eruptions-mccauley",
        folder: "Literature/Sun",
        name: "Prominence and filament eruptions seen by SDO/AIA, 2010-2014 (McCauley et al. 2015)",
        about: "The 977 prominence and filament eruptions of the SDO/AIA Filament Eruption Catalog, 24 April 2010 to 19 October 2014, taken from the HEK filament eruption events and characterised by McCauley, Su, Schanche, Evans, Su, McKillop and Reeves. Each event runs from the eruption's start to its end in the catalogue's movie, to the second. Attributes: the catalogue id and its page, the position (arcsec), an interest rating from 1 to 5, and, for 924 eruptions, the filament type (QS quiescent, AR active region, IP intermediate, PC polar crown, TE as the catalogue writes it), the eruption (F full, P partial, C confined), symmetry (S, A), direction (R radial, NR non-radial, S sideways), apparent twist, writhe and vertical threads (Y, N), a coronal cavity (Y, N, D during), the flares in the field of view, the CME (Y, N or its speed), the HEK box (arcsec) and the HEK event id. A question mark is the catalogue's uncertain value; a dash, no value, is left out. The catalogue's 61 duplicate rows (rating -1), which have no times, are left out. Converted once from catalog_table.txt.",
        credit: "McCauley, Su, Schanche, Evans, Su, McKillop and Reeves (2015), SDO/AIA Filament Eruption Catalog, https://aia.cfa.harvard.edu/filament/, no licence stated, cite the paper: Prominence and Filament Eruptions Observed by the Solar Dynamics Observatory: Statistical Properties, Kinematics, and Online Catalog, Solar Physics 290, 1703-1740, https://doi.org/10.1007/s11207-015-0699-7. In case of doubt, ask the authors.",
        url: "https://aia.cfa.harvard.edu/filament/",
        files: Files::Kept(include_str!(
            "data/mccauley_2015_aia_filament_eruptions.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "cosee-cat-warmuth",
        folder: "Literature/Heliosphere",
        name: "Solar energetic electron events at Solar Orbiter with their solar sources, 2020-2022 (CoSEE-Cat DR1, Warmuth et al. 2025)",
        about: "The 303 solar energetic electron events of CoSEE-Cat data release 1, 17 November 2020 to 30 December 2022, seen by Solar Orbiter's EPD and tied to their solar sources with STIX, EUI, RPW and Metis. Each event runs from the EPD onset to the peak, to the second. The 67 attributes are the catalogue's fields, named with their unit: the spacecraft's distance and position, the onset, peak, peak intensity and energy, the injection time by time shifting (TSA) and by velocity dispersion (VDA, with path length and uncertainties), the anisotropy (small, medium, large), composition (impulsive 231, gradual 58, intermediate 5), whether the event is part of a series or dispersive, the GOES class and STIX's estimate, the STIX flare (peak times, maximum energy, position, active region, quality of the EPD link), up to three EUI sources with their type, the RPW type III bursts (time, frequency, number) and type II, Metis, and the magnetic connection's longitude and latitude with a confidence from 1 to 4. A status of 1 means the instrument saw something, 0 that it did not; EUI's cor means occulted. Converted once from the catalogue's TAP service, table coseecat_dr1.main.",
        credit: "Warmuth, Schuller, Gómez-Herrero, Cernuda, Carcaboso, Mason, Dresing, Pacheco, Rodríguez-García, Jarry et al. (2025), CoSEE-Cat: A Comprehensive Solar Energetic Electron event Catalogue obtained from combined in situ and remote-sensing observations from Solar Orbiter, A&A 701, A20, https://doi.org/10.1051/0004-6361/202554830; catalogue at https://coseecat.aip.de, no licence stated, cite the paper. In case of doubt, ask the authors.",
        url: "https://coseecat.aip.de",
        files: Files::Kept(include_str!("data/warmuth_2025_cosee_cat.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "noaa-solar-proton-events",
        folder: "Literature/Heliosphere",
        name: "Solar proton events affecting the Earth environment, since 1976 (NOAA SWPC)",
        about: "NOAA's list of the solar proton events affecting the Earth environment, from April 1976: the events in which the >10 MeV proton flux at geostationary orbit (GOES) reaches 10 pfu, the threshold of NOAA's S1 radiation storm. Each event runs from its begin, when the flux crosses 10 pfu, to its maximum, to the minute; the list gives no end. Attributes: the >10 MeV peak flux (pfu), the NOAA region and the location of the associated flare (or Farside, Beyond the limb...), the flare (class, optical importance, and its maximum as the list writes it), whether a type II and a type IV radio burst were seen, the CME's linear speed, and the list's notes. N/A cells are left out. Read on each run from the NCEI copy of the list, which grows with each new event; the page's usual host, umbra.nascom.nasa.gov, no longer answers. One row of the page holds two events (29 January and 9 February 2024), and two events begin at the same minute (6 January 2014): each is kept.",
        credit: "NOAA Space Weather Prediction Center, Solar Proton Events Affecting the Earth Environment, via NOAA NCEI, https://www.ngdc.noaa.gov/stp/space-weather/interplanetary-data/solar-proton-events/SEP%20page%20code.html (US government work, public domain).",
        url: NOAA_PROTON_EVENTS,
        files: Files::Remote(&[NOAA_PROTON_EVENTS]),
        read: noaa_proton_events,
        part: "",
    },
    List {
        key: "sml-substorm-onsets-mcpherron",
        folder: "Literature/Earth",
        name: "Substorm onsets from the SML index by pattern recognition, 1966-2024 (McPherron 2026, submitted)",
        about: "The 314,560 negative bay onsets, taken as substorm expansion onsets, that McPherron found in the SuperMAG SML index, 1 January 1966 to 29 May 2024. A superposed epoch of the smoothed, standardised SML and its first two derivatives around an initial onset list gives average waveforms; convolved with the series and summed, they give a correlation series whose peaks are the correlation onsets. Each event is a correlation onset, to the minute. The attributes are the deposit's three files: the times of the start of the growth phase, the refined expansion onset, the fastest descent, the deepest minimum and the end of the recovery, in minutes from the correlation onset (`*_min`), and SML at each of them (nT); then the amplitude, the range of SML in the two hours centred on the onset, the bay's decrease from the refined onset to the deepest minimum (nT), its duration (min) and its width at half prominence (min). For 12,452 onsets the program could not determine the phase times, and those values are left out. Converted once from ftims.txt, fvals.txt and fadd.txt in the Zenodo archive.",
        credit: "McPherron (2026), Files produced by MATLAB script that selects negative bay onsets corresponding to the onset of a magnetospheric substorm expansion, Zenodo, https://doi.org/10.5281/zenodo.22711679, licence CC-BY-4.0; see McPherron, Application of Pattern Recognition to the Creation of a Substorm Onset List from the SML Index, submitted to JGR Space Physics. The list derives from the SuperMAG SML index, whose terms of use ask to acknowledge SuperMAG (https://supermag.jhuapl.edu) and restrict redistributing its data. In case of doubt, ask the authors.",
        url: "https://doi.org/10.5281/zenodo.22711679",
        files: Files::Kept(include_str!("data/mcpherron_2026_sml_substorm_onsets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "e-callisto-bursts",
        folder: "Literature/Sun",
        name: "Solar radio bursts seen by the e-CALLISTO network, 2020-2026",
        about: "The monthly burst lists of the e-CALLISTO network of solar radio spectrometers (about 45 MHz to 870 MHz), March 2020 to 13 December 2026. Until the end of 2024 the PI, Christian Monstein, found the bursts by eye in the dynamic spectra of the network's stations; from January 2025 a machine-learning detector (deARCE, University of Alcala) flags a burst seen at the same time by at least three stations (two in Australia and New Zealand). Each event runs from the burst's first to its last minute (24:00 is midnight at the end of the day). In 19 rows the end comes before the start, a typo by its look (14:58-14:53): each is an instant at its start, with the end as written in `end_as_written`. Attributes: `type`, the burst type (II, III, IV, V, VI, CTM continuum, RBR broadband, U, J, DCIM..., with Zurich subtypes such as III/1, IIIG and IIIGG, and the observers' question marks as written; absent when no type was given, from December 2024 to July 2026), and `stations`, the stations that saw it as the list writes them (stations in parentheses or brackets are not explained by the lists). The lists warn of false bursts from interference, bursts missed at low signal, typing errors, and late or missing months. Four rows are dated outside their monthly file (26200226 in February 2026): they are put in the file's month. Exactly repeated rows are kept once. Converted once from the monthly files; later months are not read.",
        credit: "e-CALLISTO burst lists, C. Monstein and, from 2025, the e-Callisto Collaboration (University of Alcala), https://soleil.i4ds.ch/solarradio/data/BurstLists/2010-yyyy_Monstein/; free for anyone to use, as the lists' readme says; see Benz, A. O., et al. (2009), A World-Wide Net of Solar Radio Spectrometers: e-CALLISTO, Earth, Moon, and Planets 104, 277-285, https://doi.org/10.1007/s11038-008-9267-6.",
        url: "https://soleil.i4ds.ch/solarradio/data/BurstLists/2010-yyyy_Monstein/",
        files: Files::Kept(include_str!("data/e_callisto_bursts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "forbush-decreases-izmiran-feid",
        folder: "Literature/Heliosphere",
        name: "Forbush decreases and interplanetary disturbances, 1954-2021 (IZMIRAN FEID)",
        about: "IZMIRAN's database of Forbush effects and interplanetary disturbances (FEID): 8,317 Forbush effects from March 1954 to December 2021, from the cosmic ray density and anisotropy for 10 GV particles that the global survey method derives from the neutron monitor network, with the solar wind, IMF and geomagnetic conditions and the solar source of each. Each event runs from the Forbush effect's onset to the cosmic ray density minimum (`Tmin` hours later; an instant when Tmin is not positive). Three times are joined from the database's date and time columns: `solar_event_time`, the parent solar event (as a rule the start of the X-ray flare of the CME), `cme_time`, the related LASCO CME, and `mc_start_time`, the magnetic cloud's onset. The other attributes keep the database's names, as in its parameter list (http://spaceweather.izmiran.ru/dbs/fds/full-list-parameters-eng.pdf): OType, the onset (1 shock and SSC, 2 shock, 3 weak SSC, 9 neither); SType and Source, the solar source; Qs, the quality of that identification (5 confident to 1 unreliable); Magn and MagnM, the magnitude (%) without and with the Dst correction; DMin, the largest hourly decrease; the solar wind speed, IMF and Bz extremes (VMax, HMax, Bzmin) and the times to them in hours; Kpmax, Apmax, DstMin; the anisotropy components before, at and after the onset (Axb...Pxy1, %); the CME's width and angle; the magnetic cloud's duration and size (MCdur, RMC); and more. The 59 columns of the database that the parameter list does not describe, or calls reserved (Var1, Var2), are left out. The database writes a missing value in many ways (-1, -99, -99.9, -999, 99.99, -9000000000...) depending on the parameter, and -1 can be a real value: they are kept as written. Converted once from IZMIRAN's public MariaDB copy (user cosray), which goes further than the yearly pages (1957-2019) and the archive of event files (to July 2016).",
        credit: "IZMIRAN Space Weather Prediction Center, Catalogue of the Forbush-effects and interplanetary disturbances (FEID), http://spaceweather.izmiran.ru/eng/dbs.html; see Belov, A. V. (2008), Forbush effects and their connection with solar, interplanetary and geomagnetic phenomena, Proceedings of the International Astronomical Union 4 (S257), 439-450, https://doi.org/10.1017/S1743921309029676. The site says all rights reserved. In case of doubt, ask the authors.",
        url: "http://spaceweather.izmiran.ru/eng/dbs.html",
        files: Files::Kept(include_str!("data/izmiran_feid_forbush_decreases.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "seeds-lasco-cmes",
        folder: SEEDS_FOLDER,
        name: "CMEs detected automatically in LASCO C2 images, 1996-2026 (SEEDS)",
        about: "The LASCO C2 catalogue of SEEDS (Solar Eruptive Event Detection System, George Mason University): 79,237 CMEs found and tracked by an automatic method in SOHO/LASCO C2 images, from 31 January 1996 to 22 August 2026. Each event is the CME's first detection in C2. Attributes: the number of frames it was tracked over (`frames`), its central position angle and angular width (deg), its speed from a linear fit to the height-time track (km/s) and its acceleration from a second-order fit (m/s2, absent when the page gives none), and `quicklook`, true when only quicklook data were available that day. SEEDS warns that an automated catalogue carries computational biases and that the detection rate follows the image cadence, which nearly doubled in 2010 when EIT was switched off. Several CMEs can begin in the same image at different position angles; rows that repeat exactly are kept once. Converted once from the monthly pages; later months are not read.",
        credit: SEEDS_CREDIT,
        url: "http://spaceweather.gmu.edu/seeds/lasco.php",
        files: Files::Kept(include_str!("data/seeds_lasco_cmes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "seeds-cor2-a-cmes",
        folder: SEEDS_FOLDER,
        name: "CMEs detected automatically in STEREO-A COR2 images, 2007-2026 (SEEDS)",
        about: "The SECCHI COR2 catalogue of SEEDS (Solar Eruptive Event Detection System, George Mason University) for STEREO-A: 46,269 CMEs found and tracked by the same automatic method as its LASCO catalogue, in STEREO-A COR2 images, from 5 March 2007 to 11 December 2026. Since 2014, when STEREO passed behind the Sun, the catalogue has gaps whenever COR2 data did not come back. Each event is the CME's first detection in COR2. Attributes: the number of frames it was tracked over (`frames`), its central position angle and angular width (deg), its speed from a linear fit to the height-time track (km/s) and its acceleration from a second-order fit (m/s2, absent when the file gives none). SEEDS warns that its SECCHI module has not been tested as rigorously as the LASCO one, that STEREO-B has systematic false detections, likely from saturation at the occulter arm, and advises keeping events tracked over more than 2 frames. Rows that repeat exactly are kept once. Converted once from the monthly text files; later months are not read.",
        credit: SEEDS_CREDIT,
        url: "http://spaceweather.gmu.edu/seeds/secchi.php",
        files: Files::Kept(include_str!("data/seeds_cor2_a_cmes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "seeds-cor2-b-cmes",
        folder: SEEDS_FOLDER,
        name: "CMEs detected automatically in STEREO-B COR2 images, 2007-2014 (SEEDS)",
        about: "The SECCHI COR2 catalogue of SEEDS (Solar Eruptive Event Detection System, George Mason University) for STEREO-B: 9,880 CMEs found and tracked by the same automatic method as its LASCO catalogue, in STEREO-B COR2 images, from 5 March 2007 to 26 September 2014. Contact with STEREO-B was lost on 1 October 2014. Each event is the CME's first detection in COR2. Attributes: the number of frames it was tracked over (`frames`), its central position angle and angular width (deg), its speed from a linear fit to the height-time track (km/s) and its acceleration from a second-order fit (m/s2, absent when the file gives none). SEEDS warns that its SECCHI module has not been tested as rigorously as the LASCO one, that STEREO-B has systematic false detections, likely from saturation at the occulter arm, and advises keeping events tracked over more than 2 frames. Rows that repeat exactly are kept once. Converted once from the monthly text files; later months are not read.",
        credit: SEEDS_CREDIT,
        url: "http://spaceweather.gmu.edu/seeds/secchi.php",
        files: Files::Kept(include_str!("data/seeds_cor2_b_cmes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "tracers-cusp-passes-halekas",
        folder: "Literature/Earth",
        name: "TRACERS passes through the northern cusp, September-October 2025 (Halekas 2026)",
        about: "The 149 passes of the TRACERS SV2 spacecraft through the northern magnetospheric cusp that Halekas listed, 11 September to 23 October 2025. Each event runs from the cusp entry to the exit, to the second (23 s to about 4 min). `entry_type` and `exit_type` classify each boundary as the record defines: s, no observable dispersion; d, dispersion; r, opposite dispersion; a, auroral; b, boundary layer; md, multiple dispersion. The file also uses mb (4 exits) and mr (2 entries), which the record does not define. The file lists the boundaries one per line in time order; each pair, entry then exit, is one event. Converted once from the Zenodo file cusp_boundaries.",
        credit: "Halekas (2026), Cusp Boundary Types, Zenodo, https://doi.org/10.5281/zenodo.18552793, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.18552793",
        files: Files::Kept(include_str!("data/halekas_2026_tracers_cusp_passes.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "tracers-two-point-cusp-halekas",
        folder: "Literature/Earth",
        name: "TRACERS two-point timing of cusp encounters, April-June 2026 (Halekas 2026)",
        about: "92 cusp encounters, 10 April to 29 June 2026, that Halekas timed with the two TRACERS spacecraft, all at southern magnetic latitudes (-78.7 to -62.9). Each event is an instant, the cusp encounter time of TS2. The attributes are the file's columns, as the record describes them: `spacecraft_separation` (TSC), the spacecraft time separation in orbit; `ocb_separation` (TEQ), the separation of their encounters with the open-closed field line boundary (OCB); `structure_lag` (TES), the lag of cusp structures from the correlation of the ~100 eV electron flux; `ocb_velocity` (VOCB) and `structure_velocity` (VES), the inferred velocities of the OCB and of the cusp structures, each with its propagated error; and `ocb_mlat_deg`, the OCB's magnetic latitude. The record gives no units for the times and velocities. Converted once from the Zenodo file two_point_cusp.txt.",
        credit: "Halekas (2026), TRACERS ACE two-point cusp dataset, Zenodo, https://doi.org/10.5281/zenodo.24317227, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.24317227",
        files: Files::Kept(include_str!("data/halekas_2026_tracers_two_point_cusp.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "elfin-dropouts-shen",
        folder: "Literature/Earth",
        name: "Energetic electron flux dropouts in the plasma sheet projection, ELFIN, 2020-2022 (Shen et al. 2023)",
        about: "The 145 energetic electron flux dropouts that Shen and colleagues found in the ionospheric projection of the plasma sheet with the ELFIN-A and ELFIN-B CubeSats, 29 January 2020 to 7 September 2022 (the record speaks of April 2019 to September 2022). A dropout is seen by ELFIN-A (80 events), ELFIN-B (28) or both (37). Each event runs from the earliest start to the latest end the table gives for either spacecraft, to the second; `ela_start_time`, `ela_end_time`, `elb_start_time` and `elb_end_time` keep each spacecraft's own times. One spacecraft sees a dropout for 77 s to 20 min; when both see it, their starts differ by 40 s to 36 min, so the event also covers the time between the two passes. `fac` is the table's identification of large-scale field-aligned currents in the FGM magnetometer data, as written: current good R1/up (22), ELB current good R1/up (4), ELA current good R1/up (1), current good near R1/R2 interface (1); empty for the other 117. `activity` is the event's relation to substorm and auroral activity from the SML index: recovery of enhanced auroral activity (40), substorm recovery (31), enhanced auroral activity (23), expansion of enhanced auroral activity (19), quiet time (17), substorm expansion (9), substorm growth/onset (4), substorm growth (2). The table's own summary counts 67 recovery and 29 expansion events where its rows give 71 and 28. Converted once from the Zenodo file ELFIN_flux_gap_final_event_lists_final_revision.xlsx.",
        credit: "Shen (2023), Dataset for \"Energetic electron flux dropouts measured by ELFIN in the ionospheric projection of the plasma sheet\", Zenodo, https://doi.org/10.5281/zenodo.8136713, licence CC-BY-4.0; see Shen, Artemyev, Runov, Angelopoulos, Liu, Zhang, Weygand, Wu, Tsai and Wilkins (2023), Energetic electron flux dropouts measured by ELFIN in the ionospheric projection of the plasma sheet, J. Geophys. Res. Space Physics 128, e2023JA031631, https://doi.org/10.1029/2023JA031631.",
        url: "https://doi.org/10.5281/zenodo.8136713",
        files: Files::Kept(include_str!("data/shen_2023_elfin_dropouts.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "substorms-2015-2020-kumar",
        folder: "Literature/Earth",
        name: "Substorm onset, peak and end times, 2015-2020 (Kumar 2025)",
        about: "The 6,053 substorms that Kumar listed with their onset, peak and end times, 1 January 2015 to 30 December 2020; the record does not say how they were found. Each event runs from the onset to the end, to the minute, and `peak_time` is the peak. `min_sml_nt` and `max_sml_nt` are the file's Min SML and Max SML, the minimum and maximum of the SML auroral index (nT) as the column names suggest; the file gives no unit or definition. Events last from 5 min to 4.4 days (median about 2 h); 401 last more than 10 hours, and all are kept as written. One Max SML reads 999999, a fill value, and is left empty. The file gives no time zone; the times are taken as UT. Converted once from the Zenodo file Substorms_list15-20.csv.",
        credit: "Kumar (2025), List of substorm onset, peak, and end times from 2015-2020, Zenodo, https://doi.org/10.5281/zenodo.17470238, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.17470238",
        files: Files::Kept(include_str!("data/kumar_2025_substorms.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "quasi-periodic-substorm-onsets-dimarco",
        folder: "Literature/Earth",
        name: "Quasi-periodic substorm onsets from the McPherron SML list, 1980-2015 (DiMarco et al. 2026)",
        about: "The 5,530 substorm onsets, in 1,650 quasi-periodic sequences, that DiMarco, Pulkkinen, McPherron, Henderson and Gjerloev picked from the McPherron and Chu (2018) substorm onset list, derived from SuperMAG SML bays, as a control group for sawtooth events, 16 February 1980 to 21 December 2015. They kept substorms whose bay minimum is -300 nT or below, took the characteristic recurrence period from the peak of a kernel density estimate of the intervals between onsets, and kept runs of at least 3 consecutive substorms whose every interval lies within 25% of it (about 100 to 200 min; 115 to 190 min in the file). Sawtooth-event periods were removed first. Each event is an onset, a moment to the minute, in UTC. `sequence_id` numbers the sequence (1 to 1650), `position_in_sequence` is the onset's rank in it (1 for the first) and `sequence_length` the number of onsets in the sequence (3 to 8). Converted once from the Zenodo file periodic_substorms_300.csv.",
        credit: "DiMarco, Pulkkinen, McPherron, Henderson and Gjerloev (2026), Quasi-Periodic Substorm Onset Catalog (1980-2015) Derived from the McPherron SML Substorm List, Zenodo, https://doi.org/10.5281/zenodo.20367835, licence CC-BY-4.0; see DiMarco, Pulkkinen, McPherron, Henderson and Gjerloev (2026), Comparative dynamics of substorms and sawtooth events, J. Geophys. Res. Space Physics 131, e2026JA035415, https://doi.org/10.1029/2026JA035415; derived from McPherron and Chu (2018), The midlatitude positive bay index and the statistics of substorm occurrence, J. Geophys. Res. Space Physics 123, 2831-2850, https://doi.org/10.1002/2017JA024766.",
        url: "https://doi.org/10.5281/zenodo.20367835",
        files: Files::Kept(include_str!("data/dimarco_2026_quasi_periodic_onsets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swarm-a-emic-may-2024-bozoki",
        folder: "Literature/Earth",
        name: "EMIC waves, Swarm A, during the May 2024 storm (Bozoki et al. 2026)",
        about: "The 151 EMIC (Pc1) wave events that Bozoki, Tomasik and Heilig detected automatically in the 50 Hz Level-1b magnetometer data of Swarm A (about 470 km, dawn-dusk orbit near 07 and 19 MLT) during the May 2024 geomagnetic storm, 10 to 16 May 2024 (the record covers 9 to 16 May). Events are detected independently in the two transverse components of a mean-field-aligned frame: `component` is BY (azimuthal, positive eastward; 74 events) or BZ (meridional, positive towards the Earth; 77), so a wave seen in both appears twice (24 minutes hold events in both components). Each event is a moment, the detection time to the minute. `frequency_hz` is the event's average frequency, `intensity_nt2_per_hz` its average power spectral density (nT^2/Hz; the onboard low-pass filter, cut-off near 9 Hz, is not corrected, so intensities above about 9 Hz are attenuated), `ellipticity` its average ellipticity (singular value decomposition method of Santolik et al. 2003), `lat_deg` and `lon_deg` its geographic latitude and longitude, `mlat_deg` and `mlt_h` its quasi-dipole magnetic latitude and local time. `waveband` is the most likely magnetospheric wave band: H-band (72), He-band (52) or O-band (15), found by comparing where the H+, He+ and O+ gyrofrequencies match the event frequency on the equator (T05 model) with the mapped midlatitude ionospheric trough, a proxy for the plasmapause; it is empty (12 events, NaN in the files) when the possible source regions do not overlap the trough and no band is assigned. Converted once from Events_sat_A_BY.csv and Events_sat_A_BZ.csv.",
        credit: "Bozoki, Tomasik and Heilig (2026), Swarm A and B EMIC Wave Event Database During the May 2024 Geomagnetic Storm (9-16 May 2024), Zenodo, https://doi.org/10.5281/zenodo.25184173, licence CC-BY-4.0; method: Bozoki and Heilig (2025), Spatial distribution of Pc1/EMIC waves relative to the nightside ionospheric footprint of the plasmapause, J. Geophys. Res. Space Physics 130, e2024JA033385, https://doi.org/10.1029/2024JA033385.",
        url: "https://doi.org/10.5281/zenodo.25184173",
        files: Files::Kept(include_str!("data/bozoki_2026_swarm_a_emic_may_2024.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swarm-b-emic-may-2024-bozoki",
        folder: "Literature/Earth",
        name: "EMIC waves, Swarm B, during the May 2024 storm (Bozoki et al. 2026)",
        about: "The 184 EMIC (Pc1) wave events that Bozoki, Tomasik and Heilig detected automatically in the 50 Hz Level-1b magnetometer data of Swarm B (about 510 km, pre-noon to pre-midnight orbit near 11 and 23 MLT) during the May 2024 geomagnetic storm, 9 to 16 May 2024. Events are detected independently in the two transverse components of a mean-field-aligned frame: `component` is BY (azimuthal, positive eastward; 95 events) or BZ (meridional, positive towards the Earth; 89), so a wave seen in both appears twice (23 minutes hold events in both components); in 5 minutes the same component holds two events with different values, all kept. Each event is a moment, the detection time to the minute. `frequency_hz` is the event's average frequency, `intensity_nt2_per_hz` its average power spectral density (nT^2/Hz; the onboard low-pass filter, cut-off near 9 Hz, is not corrected, so intensities above about 9 Hz are attenuated), `ellipticity` its average ellipticity (singular value decomposition method of Santolik et al. 2003), `lat_deg` and `lon_deg` its geographic latitude and longitude, `mlat_deg` and `mlt_h` its quasi-dipole magnetic latitude and local time. `waveband` is the most likely magnetospheric wave band: H-band (98), He-band (24) or O-band (18), found by comparing where the H+, He+ and O+ gyrofrequencies match the event frequency on the equator (T05 model) with the mapped midlatitude ionospheric trough, a proxy for the plasmapause; it is empty (44 events, NaN in the files) when the possible source regions do not overlap the trough and no band is assigned. Converted once from Events_sat_B_BY.csv and Events_sat_B_BZ.csv.",
        credit: "Bozoki, Tomasik and Heilig (2026), Swarm A and B EMIC Wave Event Database During the May 2024 Geomagnetic Storm (9-16 May 2024), Zenodo, https://doi.org/10.5281/zenodo.25184173, licence CC-BY-4.0; method: Bozoki and Heilig (2025), Spatial distribution of Pc1/EMIC waves relative to the nightside ionospheric footprint of the plasmapause, J. Geophys. Res. Space Physics 130, e2024JA033385, https://doi.org/10.1029/2024JA033385.",
        url: "https://doi.org/10.5281/zenodo.25184173",
        files: Files::Kept(include_str!("data/bozoki_2026_swarm_b_emic_may_2024.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mercury-bow-shock-inbound-zhong",
        folder: "Literature/Mercury",
        name: "Mercury bow shock, inbound, MESSENGER, 2011-2015 (Zhong)",
        about: "Inbound crossings of Mercury's bow shock by MESSENGER over its whole orbital mission: 4,041 passes, 23 March 2011 to 30 April 2015. Zhong picked the crossings by eye in MESSENGER magnetometer data, from abrupt changes in field strength and direction as the spacecraft went through the current layer, helped by the sharp boundary in the FIPS ion flux spectrogram. The boundary moves in and out, so a pass often crosses it several times; the record gives only the first and the last crossing of each pass. Each event runs from the first to the last crossing, to the second; an event with no stop is a pass with a single crossing (1,284 such passes). In 8 passes of 2013 the written last crossing is days or hours before the first one (it repeats an earlier pass's time); these are kept as instants at the first crossing, with the written value in `written_last_crossing`. The 13 passes where no bow shock was found (both times NAN) are left out. Converted once from the Zenodo file BS_in.dat.",
        credit: "Zhong (2024), List of Mercury's Bow Shock and Magnetopause Crossings by the MESSENGER Spacecraft, Zenodo, https://doi.org/10.5281/zenodo.13958819, licence CC-BY-4.0; see Zhong, Wan, Slavin, Wei, Lin, Chai, Raines, Rong and Han (2015), Mercury's three-dimensional asymmetric magnetopause, JGR Space Physics 120, 7658-7671, https://doi.org/10.1002/2015JA021425.",
        url: "https://doi.org/10.5281/zenodo.13958819",
        files: Files::Kept(include_str!(
            "data/zhong_2024_mercury_bow_shock_inbound.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mercury-bow-shock-outbound-zhong",
        folder: "Literature/Mercury",
        name: "Mercury bow shock, outbound, MESSENGER, 2011-2015 (Zhong)",
        about: "Outbound crossings of Mercury's bow shock by MESSENGER over its whole orbital mission: 4,043 passes, 24 March 2011 to 30 April 2015. Zhong picked the crossings by eye in MESSENGER magnetometer data, from abrupt changes in field strength and direction as the spacecraft went through the current layer, helped by the sharp boundary in the FIPS ion flux spectrogram. The boundary moves in and out, so a pass often crosses it several times; the record gives only the first and the last crossing of each pass. Each event runs from the first to the last crossing, to the second; an event with no stop is a pass with a single crossing (1,142 such passes). The 11 passes where no bow shock was found (both times NAN) are left out. Converted once from the Zenodo file BS_out.dat.",
        credit: "Zhong (2024), List of Mercury's Bow Shock and Magnetopause Crossings by the MESSENGER Spacecraft, Zenodo, https://doi.org/10.5281/zenodo.13958819, licence CC-BY-4.0; see Zhong, Wan, Slavin, Wei, Lin, Chai, Raines, Rong and Han (2015), Mercury's three-dimensional asymmetric magnetopause, JGR Space Physics 120, 7658-7671, https://doi.org/10.1002/2015JA021425.",
        url: "https://doi.org/10.5281/zenodo.13958819",
        files: Files::Kept(include_str!(
            "data/zhong_2024_mercury_bow_shock_outbound.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mercury-magnetopause-inbound-zhong",
        folder: "Literature/Mercury",
        name: "Mercury magnetopause, inbound, MESSENGER, 2011-2015 (Zhong)",
        about: "Inbound crossings of Mercury's magnetopause by MESSENGER over its whole orbital mission: 4,054 passes, 24 March 2011 to 30 April 2015. Zhong picked the crossings by eye in MESSENGER magnetometer data, from abrupt changes in field strength and direction as the spacecraft went through the current layer, helped by the sharp boundary in the FIPS ion flux spectrogram. The boundary moves in and out, so a pass often crosses it several times; the record gives only the first and the last crossing of each pass. Each event runs from the first to the last crossing, to the second; an event with no stop is a pass with a single crossing (1,602 such passes). Converted once from the Zenodo file MP_in.dat.",
        credit: "Zhong (2024), List of Mercury's Bow Shock and Magnetopause Crossings by the MESSENGER Spacecraft, Zenodo, https://doi.org/10.5281/zenodo.13958819, licence CC-BY-4.0; see Zhong, Wan, Slavin, Wei, Lin, Chai, Raines, Rong and Han (2015), Mercury's three-dimensional asymmetric magnetopause, JGR Space Physics 120, 7658-7671, https://doi.org/10.1002/2015JA021425.",
        url: "https://doi.org/10.5281/zenodo.13958819",
        files: Files::Kept(include_str!(
            "data/zhong_2024_mercury_magnetopause_inbound.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mercury-magnetopause-outbound-zhong",
        folder: "Literature/Mercury",
        name: "Mercury magnetopause, outbound, MESSENGER, 2011-2015 (Zhong)",
        about: "Outbound crossings of Mercury's magnetopause by MESSENGER over its whole orbital mission: 4,054 passes, 24 March 2011 to 30 April 2015. Zhong picked the crossings by eye in MESSENGER magnetometer data, from abrupt changes in field strength and direction as the spacecraft went through the current layer, helped by the sharp boundary in the FIPS ion flux spectrogram. The boundary moves in and out, so a pass often crosses it several times; the record gives only the first and the last crossing of each pass. Each event runs from the first to the last crossing, to the second; an event with no stop is a pass with a single crossing (1,630 such passes). Converted once from the Zenodo file MP_out.dat.",
        credit: "Zhong (2024), List of Mercury's Bow Shock and Magnetopause Crossings by the MESSENGER Spacecraft, Zenodo, https://doi.org/10.5281/zenodo.13958819, licence CC-BY-4.0; see Zhong, Wan, Slavin, Wei, Lin, Chai, Raines, Rong and Han (2015), Mercury's three-dimensional asymmetric magnetopause, JGR Space Physics 120, 7658-7671, https://doi.org/10.1002/2015JA021425.",
        url: "https://doi.org/10.5281/zenodo.13958819",
        files: Files::Kept(include_str!(
            "data/zhong_2024_mercury_magnetopause_outbound.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "mercury-bow-shock-pump",
        folder: "Literature/Mercury",
        name: "Mercury bow shock crossings found automatically, MESSENGER, 2011-2015 (Pump, Heyner and Plaschke)",
        about: "The 13,502 crossings of Mercury's bow shock that an automatic algorithm found in 1 s MESSENGER magnetometer data, 24 March 2011 to 28 April 2015 (version 2 of the list). The search ran on the intervals between the first and last bow shock crossings of each orbit leg in the list of Philpott (2020), https://doi.org/10.5683/SP2/1U6FEO, extended by 45 s on either side. The algorithm compares the mean field magnitude in two adjacent 15 s windows, 2 s apart, and keeps a crossing where their ratio exceeds a threshold (1.4 by default); of several ratio maxima within 10 s, it keeps the one with the smallest sum of variances. Each event is the crossing time, to the second, with an uncertainty of +/- 2 s. `orbit` is MESSENGER's orbit number; `x_mso_km`, `y_mso_km`, `z_mso_km` are the position in MSO (km, not aberrated); `jump_ratio` is the ratio of the mean fields on the two sides; `indicator` is the quality: 1 very clear (1,765), 2 clear (5,027), 3 unclear (6,710). The authors advise using only indicators 1 and 2. Converted once from the Zenodo file bow_shock_crossing_list_automatic_detection_Mercury_MESSENGER_20250326.csv.",
        credit: "Pump, Heyner and Plaschke (2025), Bow shock crossing list at Mercury (from MESSENGER magnetic field data), Zenodo, https://doi.org/10.5281/zenodo.15092592, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.15092592",
        files: Files::Kept(include_str!("data/pump_2025_mercury_bow_shock.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "themis-magnetopause-shue",
        folder: "Literature/Earth",
        name: "THEMIS magnetopause crossings, 2007-2008 (Shue et al. 2011)",
        about: "The 1,397 magnetopause crossings by the five THEMIS probes catalogued for Shue et al. (2011), Uneven compression levels of Earth's magnetic fields by shocked solar wind, 2 June 2007 to 31 August 2008. They were picked by hand in FGM magnetometer and ESA plasma data. Each event is the crossing time, to the second. `probe` is the THEMIS probe, tha (173), thb (246), thc (288), thd (369) or the (321); `x_gsm_re`, `y_gsm_re`, `z_gsm_re` are its position at the crossing in GSM (Earth radii). Converted once from the Zenodo file THEMIS_crossing_list.txt.",
        credit: "Shue (2026), THEMIS Probes Magnetopause Crossings List in 2007 and 2008, Zenodo, https://doi.org/10.5281/zenodo.19878057, licence CC-BY-4.0; see Shue, Chen, Hsieh, Nowada, Lee, Song, Russell, Angelopoulos, Glassmeier, McFadden and Larson (2011), Uneven compression levels of Earth's magnetic fields by shocked solar wind, JGR Space Physics 116, https://doi.org/10.1029/2010JA016149.",
        url: "https://doi.org/10.5281/zenodo.19878057",
        files: Files::Kept(include_str!("data/shue_2011_themis_magnetopause.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "artemis-thin-current-sheets-kamaletdinov",
        folder: "Literature/Earth",
        name: "Thin current sheet crossings in the lunar-distance magnetotail with current densities, ARTEMIS, 2012-2022 (Kamaletdinov et al. 2024)",
        about: "The 452 crossings of thin current sheets in Earth's magnetotail at lunar distances by ARTEMIS P1 (THEMIS-B, `thb`), 7 January 2012 to 9 December 2022, for which Kamaletdinov could reliably estimate the current density. They are the subset, out of 1,261 crossings picked by hand, where the ion flow along the sheet normal correlates with the rate of change of the main field component, so that the sheet's flapping motion turns time into distance, and where two estimates of the sheet's thickness agree within a factor of 4. Each event runs over the interval used for the minimum variance analysis of the sheet, to the minute or the second (40 s to 35 min). `jy_flapping_na_m2` (nA/m^2) is the current density estimated from the flapping motion; `jey_na_m2` and `jiy_na_m2` (nA/m^2) are given as Jey and Jiy, which the record does not define. The file does not state a frame; the paper works in aberrated GSM. `dataset_file` names the crossing's time series (field, plasma moments, position) in the record's dataset.zip. Converted once from the Zenodo file Currents_dataset.txt.",
        credit: "Kamaletdinov (2024), Dataset of thin current sheet crossings (ARTEMIS), Zenodo, https://doi.org/10.5281/zenodo.12701241, licence CC-BY-4.0; see Kamaletdinov, Artemyev, Runov and Angelopoulos (2024), Thin current sheets in the magnetotail at lunar distances: statistics of ARTEMIS observations, JGR Space Physics 129, e2023JA032130, https://doi.org/10.1029/2023JA032130.",
        url: "https://doi.org/10.5281/zenodo.12701241",
        files: Files::Kept(include_str!(
            "data/kamaletdinov_2024_artemis_current_sheets.csv"
        )),
        read: kept_table,
        part: "",
    },
    List {
        key: "sep-helios-kartavykh",
        folder: "Literature/Heliosphere",
        name: "Solar energetic particle events seen by Helios, 1974-1985 (SERPENTINE, Kartavykh et al. 2024)",
        about: "The 144 solar energetic particle (SEP) events seen by Helios A and B, 22 December 1974 to 22 January 1985, that the SERPENTINE project catalogued from the Helios data of SEPServer, with the solar sources taken mostly from flare X-ray data in Solar Geophysical Data. Each event is an instant at the earliest proton onset at either Helios, to the minute (141 events); SEPH-1000 has no onset time and starts at its flare, and SEPH-1020 and SEPH-1230 have only a date and span that whole day, as `start_from` says. `event_id` is the catalogue's ID. The flare: date, time, latitude and longitude as written (N/S, E/W), and class; `flare_time_note` marks times that are approximate, from Kallenrode (1997, private communication, also marked (K) on longitudes) or the flare maximum. `imp8_observed` says whether IMP-8 saw the event (yes 98, no 46), and `comments` are the catalogue's; [L] (58) and [P] (69) mark events also in Lario et al. (2006) and Pacheco (2019). For each spacecraft (`hea_` Helios A, `heb_` Helios B): the proton onset date and time, with `_onset_time_note` for approximate times; the footpoint latitude and longitude on the Sun from ballistic back-mapping; the distance from the Sun (au); the solar wind speed (km/s), where `_sw_speed_estimated` marks values the catalogue writes with ~ (the standard 400 km/s when there were no data, or a stream average); the Earth-Sun-spacecraft angle (deg); the associated shocks, as IDs; and comments (no event, gaps, unclear...). Helios A has an onset date for 132 events, Helios B for 52. Converted once from the Zenodo file sep-helios.csv.",
        credit: "Kartavykh, Droege, Heber, Dresing, Pacheco and Wimmer-Schweingruber (2024), SERPENTINE catalog of solar energetic particle events observed by Helios, Zenodo, https://doi.org/10.5281/zenodo.12204702, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.12204702",
        files: Files::Kept(include_str!("data/kartavykh_2024_helios_sep.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "stereo-cme-masses-kay",
        folder: "Literature/Sun/STEREO CME masses and directions (MADCAT)",
        name: "CME masses from STEREO CORSET masks, 2007-2014 (MADCAT, Kay et al. 2025)",
        about: "The 1,416 CMEs of the CORSET catalogue of STEREO coronagraph CMEs, 3 March 2007 to 22 September 2014, whose masses Kay, Vourlidas and Balmaceda computed from the CORSET masks. Each event is an instant at the CME's date and time in the CORSET catalogue, to the second. `corset_id_a` and `corset_id_b` are its CORSET ID tags as seen by STEREO A and B. For each spacecraft (`_a`, `_b`), from that spacecraft's CORSET mask: the mass (10^15 g), which is the new result, and, reproduced from CORSET, the height (solar radii), central position angle (deg), angular width (deg) and velocity (km/s). Values are missing where that spacecraft has no CORSET mask: both spacecraft have a mass for 458 CMEs, only A for 719, only B for 231, and 8 have none. A few masses and many velocities are negative, as in the file. Converted once from the Zenodo file madcatProjValues.dat.",
        credit: "Kay, Vourlidas and Balmaceda (2025), STEREO CME Mass and Direction Catalog (MADCAT), version 1.0, Zenodo, https://doi.org/10.5281/zenodo.17228397, licence CC-BY-4.0; see Kay, Vourlidas and Balmaceda (2025), New Measures of STEREO CME Masses and Directions, ApJ 994, 179, https://doi.org/10.3847/1538-4357/ae119b.",
        url: "https://doi.org/10.5281/zenodo.17228397",
        files: Files::Kept(include_str!("data/kay_2025_madcat_projected.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "stereo-cme-deprojected-masses-kay",
        folder: "Literature/Sun/STEREO CME masses and directions (MADCAT)",
        name: "Deprojected CME masses and directions from STEREO A and B, 2007-2014 (MADCAT, Kay et al. 2025)",
        about: "The 457 CMEs seen by both STEREO A and B in the CORSET catalogue, 29 May 2007 to 8 August 2014, whose CORSET masses and directions Kay, Vourlidas and Balmaceda deprojected with three techniques, numbered 1 to 3 (see the paper). Each event is an instant at the CME's date and time in the CORSET catalogue, to the second; `corset_id_a` and `corset_id_b` are its CORSET ID tags in STEREO A and B. Method 1 (`dp1_`): mass in COR2A and in COR2B (10^15 g), latitude and longitude (deg), missing for 25 CMEs. Method 2 (`dp2_`): one mass (10^15 g), latitude in COR2A and in COR2B, and longitude (deg). Method 3 (`dp3_`): mass in COR2A and COR2B (10^15 g), latitude in COR2A and COR2B, and longitude (deg). Longitudes run 0 to 360 deg; the README does not name their frame. Converted once from the Zenodo file madcatDeprojValues.dat.",
        credit: "Kay, Vourlidas and Balmaceda (2025), STEREO CME Mass and Direction Catalog (MADCAT), version 1.0, Zenodo, https://doi.org/10.5281/zenodo.17228397, licence CC-BY-4.0; see Kay, Vourlidas and Balmaceda (2025), New Measures of STEREO CME Masses and Directions, ApJ 994, 179, https://doi.org/10.3847/1538-4357/ae119b.",
        url: "https://doi.org/10.5281/zenodo.17228397",
        files: Files::Kept(include_str!("data/kay_2025_madcat_deprojected.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "stereo-cme-gcs-masses-kay",
        folder: "Literature/Sun/STEREO CME masses and directions (MADCAT)",
        name: "CME masses from GCS reconstructions, STEREO, 2007-2014 (MADCAT, Kay et al. 2025)",
        about: "340 graduated cylindrical shell (GCS) reconstructions of 271 CMEs seen by STEREO, 31 March 2007 to 15 August 2014, taken from the LLAMACoRe database, with the masses Kay, Vourlidas and Balmaceda computed by projecting each GCS shape onto COR2A and COR2B. Each event is an instant at the CME's date and time in the CORSET catalogue, to the second; for the 56 rows with no associated CORSET ID, it equals the reconstruction's time. A CME reconstructed in several source catalogues has a row for each: `source_catalog` (AFFECTSgcs 227, Kay 45, Sachdeva 38, Martinic 20, Gui 10; see Kay and Palmerio 2024) and `source_time`, the time of the reconstruction there. `corset_id_a` and `corset_id_b` are the CORSET ID tags in STEREO A and B. Reproduced from the source catalogue: GCS latitude and Stonyhurst longitude (deg), tilt counterclockwise from solar west (deg), `half_width_deg` (the GCS half angle), the shape parameter `kappa`, height (solar radii) and, for 94 rows, the velocity derived from two or more reconstructions (km/s). New: the mass in COR2A and in COR2B (10^15 g), missing where there was a data gap or problem. Converted once from the Zenodo file madcatGCSValues.dat.",
        credit: "Kay, Vourlidas and Balmaceda (2025), STEREO CME Mass and Direction Catalog (MADCAT), version 1.0, Zenodo, https://doi.org/10.5281/zenodo.17228397, licence CC-BY-4.0; see Kay, Vourlidas and Balmaceda (2025), New Measures of STEREO CME Masses and Directions, ApJ 994, 179, https://doi.org/10.3847/1538-4357/ae119b.",
        url: "https://doi.org/10.5281/zenodo.17228397",
        files: Files::Kept(include_str!("data/kay_2025_madcat_gcs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "dh-type-ii-wind-stereo-mohan",
        folder: "Literature/Sun",
        name: "DH type II radio bursts seen by Wind and STEREO, with their CMEs and flares, 2006-2023 (Mohan et al. 2024)",
        about: "The 163 decameter-hectometric (DH) type II radio bursts seen by Wind and STEREO A and B, 5 December 2006 to 20 June 2023, for which Mohan et al. estimated the radio flux in the 3-7 MHz band, with their associated CME and flare. Each event runs from the burst's start to its end, to the minute. Attributes: start and end frequency (kHz); `detected_by`, every spacecraft that saw it; `best_mission`, the one with the longest-lived signature, best frequency extent and good data (Wind 79, STA 54, STB 30); `peak_flux_3_7mhz_log_sfu`, the maximum 3-7 MHz flux in the best mission's data, and `background_flux_log_sfu`, the typical flux outside flaring (log SFU). Quality: `data_quality` rates the data of Wind (W), STEREO A (A) and B (B) as 0 (gap), 1 (poor) or 2 (good); `event_quality` rates the burst's shape (S) and intensity (I) from 1 to 3, and events with both above 1 are generally reliable; `flux_reliability` gives F, how crowded the 3-7 MHz spectrum is (0 best, 1 barely reliable, 2 unreliable), and R, 1 when the 3-7 MHz flux represents the whole burst and 0 when not. The CME, from the CDAW LASCO catalogue: `cme_time`, width (deg) and speed (km/s). The flare: location, NOAA region (where DIM and EP also appear, undefined in the record) and GOES class. For the 118 events of the authors' List 1, those with good X-ray and CME estimates: the reconnection flux by the FRED technique (Mx, 43 events), `abs_b_g`, the unsigned magnetic flux given as |B| in G (41), and the >30 MeV proton flux (cm^-2 s^-1 sr^-1, 8). `in_list_1` marks List 1, `in_list_2` its 25 events with reliable shape, intensity and flux (S and I above 1, F0R1) and a reconnection flux. Two end dates are written 9 and 10 days before their starts, with end times just after the start times; they are read as same-day ends and `end_date_as_written` keeps the file's date. Converted once from the Zenodo files Full_catalog_web.xlsx, List_1_web.xlsx and List_2_web.xlsx.",
        credit: "Mohan, Gopalswamy, Raju and Akiyama (2024), Flare-CME-type II events observed by Wind and/or Stereo spacecraft, Zenodo, https://doi.org/10.5281/zenodo.13993511, licence CC-BY-4.0; see Mohan, Gopalswamy, Raju and Akiyama (2024), A catalog of multi-vantage point observations of type-II bursts: Statistics and correlations, Proceedings of the IAU 20 (S388), 345-351, https://doi.org/10.1017/S1743921324001558, and Mohan, Gopalswamy, Raju and Akiyama (2024), Novel scaling laws to derive spatially resolved flare and CME parameters from sun-as-a-star observables, A&A 691, L8, https://doi.org/10.1051/0004-6361/202451072.",
        url: "https://doi.org/10.5281/zenodo.13993511",
        files: Files::Kept(include_str!("data/mohan_2024_dh_type_ii.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "dh-type-iii-flares-mohan",
        folder: "Literature/Sun/Flares with and without DH type III bursts (Mohan et al. 2026)",
        name: "DH type III radio bursts with C5 or larger flares, 2006-2024 (Mohan et al. 2026)",
        about: "The 538 decameter-hectometric (DH) type III radio bursts associated with soft X-ray flares of class C5 or above with source longitudes within 55 deg, 7 December 2006 to 21 December 2024, catalogued by Mohan et al. Each event runs from the burst's start to its end, to the minute; three cross midnight and end the next day. `duration_min` is the file's duration, which often differs from end minus start. The burst: `peak_flux_log_sfu` and `integrated_flux_sfu_s`. The flare: start and peak times, `flare_rise_min`, GOES class, SXR peak flux (W/m^2) and location; `time_wrt_flare_peak_min` is the flare peak time minus the type III peak time (min). Quality, as the README defines it: `pk_rank`, how close the radio peak is to the SXR peak, 1 (between flare start and mid-rise) to 4 (up to an hour after the peak); `m_score`, 1 a single clear burst, 2 two close peaks (integrated flux unreliable), 3 complex (association and peak flux uncertain); `data_quality`, 0 poor, 1 fit for peak flux only, 2 good; `event_complexity`, 0 robust flare and CME, 1 uncertain CME, 2 SXR profile contaminated, 3 both. The CME: speed (km/s) and width (deg); 243 events have both 0, which the README does not explain. `dh_type_ii` is 1 when a DH type II was present (84) and 0 when not (451); 3 events have -1, which the README does not define. `sep_peak_10mev_pfu` is the peak >10 MeV proton flux (pfu), 0 when the association is unclear and -1 when there was no SEP event. `gle` is 1 for the 3 events with a ground level enhancement, -1 otherwise. Converted once from the Zenodo file gC5_TypeIIIFlx_in55lon_200612-202501.csv.",
        credit: "Mohan, Akiyama, Makela and Gopalswamy (2026), SXR flares with and without DH type-III bursts & S-type-III bursts, Zenodo, https://doi.org/10.5281/zenodo.21133265, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.21133265",
        files: Files::Kept(include_str!("data/mohan_2026_dh_type_iii_flares.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "flares-without-dh-type-iii-mohan",
        folder: "Literature/Sun/Flares with and without DH type III bursts (Mohan et al. 2026)",
        name: "C5 or larger flares without DH type III bursts, 2006-2024 (Mohan et al. 2026)",
        about: "The 196 soft X-ray flares of class C5 or above with source longitudes within 55 deg, 7 December 2006 to 30 December 2024, for which Mohan et al. identified no decameter-hectometric (DH) type III burst. Each event runs from the flare's start to its peak, to the minute; the file gives no end. Attributes: GOES class, SXR peak flux (W/m^2) and location. For the closest DH type III, when there is one (147 flares): its peak flux (log SFU), `closest_type_iii_time_wrt_flare_peak_min` (the flare peak time minus the type III peak time, min) and `pk_rank` (1 to 4, the closeness of the radio peak to the SXR peak, as defined for the type III catalogue). `data_quality` is the radio data quality, 2 (good) for all. CME speed (km/s) and width (deg) are given for 16 flares. `sep_peak_10mev_pfu` is the peak >10 MeV proton flux (pfu): -1, no SEP event, for 195 flares, and 22 for one. Converted once from the Zenodo file gC5_noTypeIII_200612-202501_web.csv.",
        credit: "Mohan, Akiyama, Makela and Gopalswamy (2026), SXR flares with and without DH type-III bursts & S-type-III bursts, Zenodo, https://doi.org/10.5281/zenodo.21133265, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.21133265",
        files: Files::Kept(include_str!("data/mohan_2026_flares_without_type_iii.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "s-type-iii-bursts-mohan",
        folder: "Literature/Sun/Flares with and without DH type III bursts (Mohan et al. 2026)",
        name: "DH type II bursts with S-type III bursts, 1997-2023 (Mohan et al. 2026)",
        about: "The 26 decameter-hectometric (DH) type II radio bursts, 4 November 1997 to 7 May 2023, during which Mohan et al. identified S-type III bursts. Each event runs from the type II's start to its end, to the minute. The file writes the end and CME dates as month/day; the year is the start's. Two ends written 24:00 are midnight of the next day. Attributes: the type II's start and end frequencies (`start_freq_khz`, `end_freq_khz`; the header says MHz, but the values, 28 to 16000, are kHz as for the DH band); `s_type_iii_confidence`, 1 a confident detection (22) and 0 a likely one (4); the flare's location, GOES class and SXR peak flux (W/m^2), missing for 2 limb events; the CME's time, speed (km/s) and width (deg), where `cme_width_lower_limit` marks the two widths written as >170 and >188; and `sep_peak_10mev_pfu`, the peak >10 MeV proton flux (pfu), 0 when the association is unclear and -1 when there was no SEP event. Converted once from the Zenodo file S-typeIII_events.csv.",
        credit: "Mohan, Akiyama, Makela and Gopalswamy (2026), SXR flares with and without DH type-III bursts & S-type-III bursts, Zenodo, https://doi.org/10.5281/zenodo.21133265, licence CC-BY-4.0.",
        url: "https://doi.org/10.5281/zenodo.21133265",
        files: Files::Kept(include_str!("data/mohan_2026_s_type_iii.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-switchbacks-huang",
        folder: "Literature/Heliosphere",
        name: "Switchbacks at Parker Solar Probe, encounters 1-24, 2018-2025 (Huang 2026)",
        about: "The 6,397 magnetic switchbacks that Huang found in Parker Solar Probe data in encounters 1 to 24, 31 October 2018 to 23 June 2025, with the criteria of Huang et al. (2023); encounter 3 is left out for a PSP/SWEAP data gap. Each event is the switchback's spike, its core structure, from start to end, to the second. `encounter` is PSP's encounter number. Around the spike, `leading_quiet_start` and `leading_quiet_end` bound the leading quiet period and `trailing_quiet_start` and `trailing_quiet_end` the trailing one; the leading transition region runs from the leading quiet end to the spike start, the trailing one from the spike end to the trailing quiet start. `quality_flag` 1 marks candidates found by the automated code (4,653), and higher flags better events (2: 1,300; 3: 310; 4: 79; 5: 55). The lists of encounters 1 to 8 (3,113 events) were corrected by hand; those of encounters 9 to 24 (3,284 events, all flag 1) still need a manual selection of the boundaries, as the record says. In 3 events of encounter 2 the quiet and transition boundaries overlap slightly; they are kept as written. Converted once from the 24 per-encounter Zenodo files E01_PSP_switchback_event_list.csv to E24_PSP_switchback_event_list_v0.csv.",
        credit: "Huang (2026), Switchback Event Lists derived from Parker Solar Probe observations during E01 to E24, Zenodo, https://doi.org/10.5281/zenodo.18226177, licence CC-BY-4.0; see Huang, Kasper, Fisk et al. (2023), The Structure and Origin of Switchbacks: Parker Solar Probe Observations, ApJ 952, 33, https://doi.org/10.3847/1538-4357/acd17e.",
        url: "https://doi.org/10.5281/zenodo.18226177",
        files: Files::Kept(include_str!("data/huang_2026_psp_switchbacks.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "psp-near-sun-switchbacks-li",
        folder: "Literature/Heliosphere",
        name: "Near-Sun switchbacks at Parker Solar Probe, encounters 1-24, 2018-2025 (Li and Shi 2026)",
        about: "The 4,971 magnetic switchbacks that Li and Shi catalogued in Parker Solar Probe data in encounters 1 to 24, 31 October 2018 to 24 June 2025. According to Li, Shi and Ding (2026), the catalogue covers 10 to 55 solar radii and picks magnetic field reversals with a stable field magnitude and strahl-electron polarity. Each event runs from the switchback's start to its end, to the minute; 575 start and end in the same minute. `encounter` is PSP's encounter number. 11 rows that repeat another row exactly are kept once. Converted once from the Zenodo file switchback_catalog.csv.",
        credit: "Li and Shi (2026), Near-Sun Magnetic Switchback Catalog from Parker Solar Probe Data during Encounter 01-24, Zenodo, https://doi.org/10.5281/zenodo.21314515, licence CC-BY-4.0; see Li, Shi and Ding (2026), Radial Evolution of Near-Sun Magnetic Switchback Alfvenicity, Occurrence Rate, and Size, ApJ 1011, 126, https://doi.org/10.3847/1538-4357/aeab8e.",
        url: "https://doi.org/10.5281/zenodo.21314515",
        files: Files::Kept(include_str!("data/li_2026_psp_switchbacks.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sidc-flares",
        folder: SIDC_FOLDER,
        name: "Flares evaluated by the SIDC forecasters, since March 2024",
        about: "The solar flares that the forecasters on duty at the SIDC (Royal Observatory of Belgium) evaluate, as a rule those of GOES class C and above, from 25 March 2024; about 8,500 when added, and growing. Each event runs from the flare's start to its end, to the minute. Attributes: `class`, the GOES class (absent for some); `peak_time`; `issue_time`, when the forecaster evaluated it; `location_time`, when its location was estimated (the peak time when the forecaster made the flare by hand from AIA images); and `longitude_deg` and `latitude_deg`, the location in Stonyhurst coordinates. The event's id is the SIDC's identifier of this evaluation. Read on each run from the SIDC VO-TAP table sidc_flare.",
        credit: SIDC_CREDIT,
        url: "https://vo-tap.oma.be/tap",
        files: Files::Remote(&[SIDC_FLARE]),
        read: sidc_table,
        part: "start_time end_time",
    },
    List {
        key: "sidc-cmes",
        folder: SIDC_FOLDER,
        name: "CMEs evaluated by the SIDC forecasters, since 2013",
        about: "The coronal mass ejections that the forecasters on duty at the SIDC (Royal Observatory of Belgium) evaluate, from January 2013 (the earlier ones entered as historical evaluations in May 2025); about 790 when added, and growing. Each event is the CME's departure time, the earliest of its 2D detections, to the minute. Attributes: `issue_time`, when it was evaluated; `backsided`, whether it comes from the far side of the Sun; and, for the CMEs with a consolidated 3D estimate (about 130): `at_21_5_rs_time`, the estimated time at 21.5 solar radii; `longitude_deg` and `latitude_deg`, its principal direction in Stonyhurst coordinates; `width_deg` and `speed_km_s`, its deprojected width and speed; and `source_longitude_deg` and `source_latitude_deg`, its source region. The event's id is the SIDC's identifier of this evaluation. Read on each run from the SIDC VO-TAP table sidc_cme.",
        credit: SIDC_CREDIT,
        url: "https://vo-tap.oma.be/tap",
        files: Files::Remote(&[SIDC_CME]),
        read: sidc_table,
        part: "departure_time departure_time",
    },
    List {
        key: "sidc-icme-arrivals",
        folder: SIDC_FOLDER,
        name: "ICME arrivals at Earth of the SIDC's CMEs, since 2013",
        about: "The arrivals at Earth that the SIDC forecasters evaluated for their CMEs, from 2013; about 284 when added, and growing. Each event runs from the CME's departure from the Sun to the ICME's observed arrival, to the minute: the CME's transit. `observed_speed_km_s` is the largest observed speed of the arrival, and -1 when the ICME did not arrive (66 when added); such an event, like the two with no arrival time, is an instant at the departure. Three arrivals are written before their departure (one a year early, 2012-10-30 for a CME of 2013-10-28): these too are instants at the departure, and `arrival_time` keeps the arrival as written. `impact_time` and `observed_kmax` are the CME's observed geomagnetic impact, the time and largest K index (-1 when the expected impact did not come); `target` is Earth. The CME is the one of the SIDC CME list whose identifier the event's id holds. Read on each run from the SIDC VO-TAP tables sidc_icme_arrival, sidc_cme and sidc_geomagnetic_impact, joined by their link tables.",
        credit: SIDC_CREDIT,
        url: "https://vo-tap.oma.be/tap",
        files: Files::Remote(&[SIDC_ICME]),
        read: sidc_table,
        part: "departure_time arrival",
    },
    List {
        key: "coronal-jets-solar-jet-hunter",
        folder: "Literature/Sun",
        name: "Coronal jets at 304 A found by Solar Jet Hunter volunteers, 2011-2016 (Musset et al.)",
        about: "The 883 coronal jets of the first release of Solar Jet Hunter, a Zooniverse citizen science project: volunteers watched SDO/AIA 304 A movies of the jet candidates of the Heliophysics Event Knowledgebase (HEK), 20 January 2011 to 24 December 2016, marked each jet's start, end and base, and boxed it; their answers were aggregated into one consensus jet. Each event runs from the jet's start for its duration (`duration_min`), to the second. Attributes: `sjh_id`, the project's identifier (date and hour, then the jet's rank in the hour); `hek_event`, the HEK coronal jet event the jet was found in (one can hold several jets); the base in helioprojective coordinates (`base_x_arcsec`, `base_y_arcsec`, with their standard deviations, 0 when the jet was in one subject only) and in longitude and latitude (deg); `max_height_arcsec`, the largest height reached, with its upper and lower errors; `width_arcsec`, the jet box's mean width, and its standard deviation; `velocity_arcsec_s`, the velocity estimate (absent when it could not be computed); and `sigma`, 1 minus the intersection over union of the volunteers' boxes. The file's binary quality flag is split in three: `shorter_than_6_min` (for many, a jet found in one subject), `no_velocity` (the largest height was reached in the jet's first subject) and `base_off_limb` (base longitude beyond 90 degrees). Converted once from the DRUM file Jet_clusters_3.0_2.0_paperID.csv.",
        credit: "Musset, Sankar, Lasko, Jol, Glesener, Fleishman, Panesar, Zhang, Hurlburt, Fortson, Ostlund, Alnahari, Jeunon and Kapsiak (2023), Solar Jet Hunter: Jet Catalog from HEK Events 2011-2016, Data Repository for the University of Minnesota (DRUM), https://doi.org/10.13020/83de-jf51, licence CC BY-NC 3.0 US (non-commercial use only); see Musset et al. (2024), Solar Jet Hunter: A citizen science initiative to identify and characterize coronal jets at 304 A, Astronomy and Astrophysics 688, A127, https://doi.org/10.1051/0004-6361/202348074.",
        url: "https://doi.org/10.13020/83de-jf51",
        files: Files::Kept(include_str!("data/musset_2023_solar_jet_hunter.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swpc-radio-sweeps",
        folder: SWPC_EVENTS_FOLDER,
        name: "Sweep-frequency solar radio bursts in NOAA's edited event lists, 1996-2026",
        about: "The 61,579 sweep-frequency radio burst reports (RSP) of NOAA SWPC's edited solar event lists. Each event runs from the burst's begin to its end. Attributes: `frequency_range_mhz` as written, and `low_frequency_mhz` and `high_frequency_mhz` when it reads as a range; `burst_type`, II (slow drift), III (fast drift), IV (broadband smooth continuum), V (brief continuum after type III), VI (series of type III for 10 min or more), VII (series of type III and V) or CTM (long-lived decametric continuum); `intensity`, 1 minor, 2 significant, 3 major; `shock_speed_km_s`, given for some type II bursts; `quality`, C corrected, G good, U uncertain. SWPC compiles the lists from the preliminary reports of contributing observatories, edited by the forecaster on duty; incorrect, missed and incomplete reports are possible. Each row is one report: `swpc_event` (day and number) groups the reports of one event, and `selected` is true for the report the forecaster chose to stand for several. Begin, maximum and end are to the minute; a maximum or end earlier than the begin is on the next day. A time can be qualified (`begin_qualifier`, `peak_qualifier`, `end_qualifier`): after, before or uncertain. `observatory` is the reporting site (CUL Culgoora, HOL Holloman, LEA Learmonth, PAL Palehua, RAM Ramey, SAG Sagamore Hill, SVI San Vito, and others; G12 and the like are GOES spacecraft). `region` is the NOAA active region; the reports write 4 digits, so past region 10000 (June 2002) 0528 stands for 10528, and the full number is given here (0000, no region, is left out). Converted once from the NCEI copy of the daily files, 31 July 1996 to early December 2026; later days are not read.",
        credit: SWPC_EVENTS_CREDIT,
        url: SWPC_EVENTS_URL,
        files: Files::Kept(include_str!("data/swpc_events_rsp.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swpc-halpha-flares",
        folder: SWPC_EVENTS_FOLDER,
        name: "H-alpha flares in NOAA's edited event lists, 1996-2026",
        about: "The 41,318 optical flare reports (FLA) of NOAA SWPC's edited solar event lists, flares seen in H-alpha. Each event runs from the flare's begin to its end, with `peak_time` its maximum. Attributes: `location`, heliographic latitude and longitude from the central meridian (e.g. S10E34); `importance`, the corrected area at maximum (S subflare up to 2 square degrees, then 1 to 4) and the brightness (F faint, N normal, B brilliant), e.g. SF or 1N; `characteristics`, such as ERU (several eruptive centres), DSD (dark surge on the disk), PRB (parallel ribbon), VWL (visible in white light), UMB, LPS, YSR, BPT, HSS, DSF, BLU; `quality`, the observing conditions from 1 (very poor) to 5 (excellent). SWPC compiles the lists from the preliminary reports of contributing observatories, edited by the forecaster on duty; incorrect, missed and incomplete reports are possible. Each row is one report: `swpc_event` (day and number) groups the reports of one event, and `selected` is true for the report the forecaster chose to stand for several. Begin, maximum and end are to the minute; a maximum or end earlier than the begin is on the next day. A time can be qualified (`begin_qualifier`, `peak_qualifier`, `end_qualifier`): after, before or uncertain. `observatory` is the reporting site (CUL Culgoora, HOL Holloman, LEA Learmonth, PAL Palehua, RAM Ramey, SAG Sagamore Hill, SVI San Vito, and others; G12 and the like are GOES spacecraft). `region` is the NOAA active region; the reports write 4 digits, so past region 10000 (June 2002) 0528 stands for 10528, and the full number is given here (0000, no region, is left out). Converted once from the NCEI copy of the daily files, 31 July 1996 to early December 2026; later days are not read.",
        credit: SWPC_EVENTS_CREDIT,
        url: SWPC_EVENTS_URL,
        files: Files::Kept(include_str!("data/swpc_events_fla.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swpc-filament-disappearances",
        folder: SWPC_EVENTS_FOLDER,
        name: "Filament disappearances in NOAA's edited event lists, 1996-2026",
        about: "The 3,300 filament disappearance reports (DSF) of NOAA SWPC's edited solar event lists. Each event runs from the begin to the end, often qualified (after, before), as the disappearance falls between two observations. Attributes: `location` (given since September 2003), and `particulars` as written, which SWPC's description of the lists does not define for this type; `quality` is the observing conditions from 1 to 5. SWPC compiles the lists from the preliminary reports of contributing observatories, edited by the forecaster on duty; incorrect, missed and incomplete reports are possible. Each row is one report: `swpc_event` (day and number) groups the reports of one event, and `selected` is true for the report the forecaster chose to stand for several. Begin, maximum and end are to the minute; a maximum or end earlier than the begin is on the next day. A time can be qualified (`begin_qualifier`, `peak_qualifier`, `end_qualifier`): after, before or uncertain. `observatory` is the reporting site (CUL Culgoora, HOL Holloman, LEA Learmonth, PAL Palehua, RAM Ramey, SAG Sagamore Hill, SVI San Vito, and others; G12 and the like are GOES spacecraft). `region` is the NOAA active region; the reports write 4 digits, so past region 10000 (June 2002) 0528 stands for 10528, and the full number is given here (0000, no region, is left out). Converted once from the NCEI copy of the daily files, 31 July 1996 to early December 2026; later days are not read.",
        credit: SWPC_EVENTS_CREDIT,
        url: SWPC_EVENTS_URL,
        files: Files::Kept(include_str!("data/swpc_events_dsf.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swpc-fixed-frequency-bursts",
        folder: SWPC_EVENTS_FOLDER,
        name: "Fixed-frequency solar radio bursts in NOAA's edited event lists, 1996-2026",
        about: "The 56,765 fixed-frequency radio burst reports (RBR) of NOAA SWPC's edited solar event lists, at 245, 410, 610, 1415, 2695, 4995, 8800 or 15400 MHz. Each event runs from the burst's begin to its end, with `peak_time` its maximum. Attributes: `frequency_mhz`; `peak_flux_sfu`, the peak above the pre-burst background, in solar flux units (10^-22 W m^-2 Hz^-1); `other_particulars`, any further text of the report; `quality`, C corrected, G good, U uncertain. SWPC compiles the lists from the preliminary reports of contributing observatories, edited by the forecaster on duty; incorrect, missed and incomplete reports are possible. Each row is one report: `swpc_event` (day and number) groups the reports of one event, and `selected` is true for the report the forecaster chose to stand for several. Begin, maximum and end are to the minute; a maximum or end earlier than the begin is on the next day. A time can be qualified (`begin_qualifier`, `peak_qualifier`, `end_qualifier`): after, before or uncertain. `observatory` is the reporting site (CUL Culgoora, HOL Holloman, LEA Learmonth, PAL Palehua, RAM Ramey, SAG Sagamore Hill, SVI San Vito, and others; G12 and the like are GOES spacecraft). `region` is the NOAA active region; the reports write 4 digits, so past region 10000 (June 2002) 0528 stands for 10528, and the full number is given here (0000, no region, is left out). Converted once from the NCEI copy of the daily files, 31 July 1996 to early December 2026; later days are not read.",
        credit: SWPC_EVENTS_CREDIT,
        url: SWPC_EVENTS_URL,
        files: Files::Kept(include_str!("data/swpc_events_rbr.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swpc-radio-noise-storms",
        folder: SWPC_EVENTS_FOLDER,
        name: "Solar radio noise storms in NOAA's edited event lists, 1996-2026",
        about: "The 2,463 radio noise storm reports (RNS) of NOAA SWPC's edited solar event lists. Each event runs from the storm's begin to its end, with `peak_time` its maximum. Attributes: `frequency_mhz`; `peak_flux_sfu`, the report's value, which SWPC's description defines for fixed-frequency bursts only (a peak flux in solar flux units) and not for storms; `other_particulars`; `quality`, C corrected, G good, U uncertain. SWPC compiles the lists from the preliminary reports of contributing observatories, edited by the forecaster on duty; incorrect, missed and incomplete reports are possible. Each row is one report: `swpc_event` (day and number) groups the reports of one event, and `selected` is true for the report the forecaster chose to stand for several. Begin, maximum and end are to the minute; a maximum or end earlier than the begin is on the next day. A time can be qualified (`begin_qualifier`, `peak_qualifier`, `end_qualifier`): after, before or uncertain. `observatory` is the reporting site (CUL Culgoora, HOL Holloman, LEA Learmonth, PAL Palehua, RAM Ramey, SAG Sagamore Hill, SVI San Vito, and others; G12 and the like are GOES spacecraft). `region` is the NOAA active region; the reports write 4 digits, so past region 10000 (June 2002) 0528 stands for 10528, and the full number is given here (0000, no region, is left out). Converted once from the NCEI copy of the daily files, 31 July 1996 to early December 2026; later days are not read.",
        credit: SWPC_EVENTS_CREDIT,
        url: SWPC_EVENTS_URL,
        files: Files::Kept(include_str!("data/swpc_events_rns.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "swpc-sxi-flares",
        folder: SWPC_EVENTS_FOLDER,
        name: "GOES SXI flares in NOAA's edited event lists, 2004-2007",
        about: "The 3,923 GOES Solar X-ray Imager flare reports (XFL) of NOAA SWPC's edited solar event lists, January 2004 to March 2007: SWPC's algorithm, triggered by a GOES X-ray event, finds the brightest area in the latest SXI image and assigns the closest active region (a west limb event can get a region that rotated off the disk). Each event runs from the begin, minutes after the X-ray event's, to the end, the last SXI image before the X-ray event's end, with `peak_time` the most intense image. Attributes: `location`; `max_area` and `max_intensity`, as the lists give them, without units. SWPC compiles the lists from the preliminary reports of contributing observatories, edited by the forecaster on duty; incorrect, missed and incomplete reports are possible. Each row is one report: `swpc_event` (day and number) groups the reports of one event, and `selected` is true for the report the forecaster chose to stand for several. Begin, maximum and end are to the minute; a maximum or end earlier than the begin is on the next day. A time can be qualified (`begin_qualifier`, `peak_qualifier`, `end_qualifier`): after, before or uncertain. `observatory` is the reporting site (CUL Culgoora, HOL Holloman, LEA Learmonth, PAL Palehua, RAM Ramey, SAG Sagamore Hill, SVI San Vito, and others; G12 and the like are GOES spacecraft). `region` is the NOAA active region; the reports write 4 digits, so past region 10000 (June 2002) 0528 stands for 10528, and the full number is given here (0000, no region, is left out). Converted once from the NCEI copy of the daily files, 31 July 1996 to early December 2026; later days are not read.",
        credit: SWPC_EVENTS_CREDIT,
        url: SWPC_EVENTS_URL,
        files: Files::Kept(include_str!("data/swpc_events_xfl.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "noaa-sid-swf",
        folder: SID_FOLDER,
        name: "Short wave fadeouts, station reports 1969-2008 (NOAA SID)",
        about: "Short wave fadeouts (SWF): sudden fades of distant HF transmissions (1-30 MHz) on field-strength recordings. 26,292 reports, 1969-2008. Attributes: `dropout`, how the signal fell (S sudden, SL slow, G gradual), and `importance`. Each event is one station's report of the ionosphere's response to a solar flare, so a flare appears once for each station that reported it. The event runs from the start to the end of the disturbance, to the minute, with `peak_time` its maximum; an end or maximum earlier than the start is on the next day, and a report without an end is a point. A time can be qualified (`begin_qualifier`, `end_qualifier`, `peak_qualifier`): after, before or uncertain. Other attributes: `station`, the reporting station's code (NCEI's station list: https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/documentation/stations_sudden-ionospheric-distrubances_reports.pdf); `transmitter`, the call letters and frequency of the monitored transmitter; `definiteness`, the observer's confidence in the event from 0 to 5. Importance runs from 1- (weakest) to 3+ (strongest). Some lines, mostly before 1990, do not fit the published columns: such a report keeps its line as `report`, with the cells that still read. A line repeated word for word is kept once; reports sharing a day, start, station and transmitter are numbered. Read from NCEI's yearly files, 1969 to 2014, when the archive ends; the 1958-1968 files, in another layout, are in the 1958-1968 list beside this one.",
        credit: SID_CREDIT,
        url: SID_URL,
        files: Files::Together(&SID_FILES),
        read: sid_reports,
        part: "swf",
    },
    List {
        key: "noaa-sid-scna",
        folder: SID_FOLDER,
        name: "Sudden cosmic noise absorption, station reports 1969-1985 (NOAA SID)",
        about: "Sudden cosmic noise absorption (SCNA): sudden drops of the galactic radio noise at about 18 to 25 MHz, followed by a gradual recovery. 1,605 reports, 1969-1985. Attributes: `absorption_percent`, the percentage decrease, and `importance`. Each event is one station's report of the ionosphere's response to a solar flare, so a flare appears once for each station that reported it. The event runs from the start to the end of the disturbance, to the minute, with `peak_time` its maximum; an end or maximum earlier than the start is on the next day, and a report without an end is a point. A time can be qualified (`begin_qualifier`, `end_qualifier`, `peak_qualifier`): after, before or uncertain. Other attributes: `station`, the reporting station's code (NCEI's station list: https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/documentation/stations_sudden-ionospheric-distrubances_reports.pdf); `transmitter`, the call letters and frequency of the monitored transmitter; `definiteness`, the observer's confidence in the event from 0 to 5. Importance runs from 1- (weakest) to 3+ (strongest). Some lines, mostly before 1990, do not fit the published columns: such a report keeps its line as `report`, with the cells that still read. A line repeated word for word is kept once; reports sharing a day, start, station and transmitter are numbered. Read from NCEI's yearly files, 1969 to 2014, when the archive ends; the 1958-1968 files, in another layout, are in the 1958-1968 list beside this one.",
        credit: SID_CREDIT,
        url: SID_URL,
        files: Files::Together(&SID_FILES),
        read: sid_reports,
        part: "scna",
    },
    List {
        key: "noaa-sid-sea",
        folder: SID_FOLDER,
        name: "Sudden enhancements of atmospherics, station reports 1969-2010 (NOAA SID)",
        about: "Sudden enhancements or decreases of atmospherics (SEA, SDA): sudden rises or falls of the low-frequency atmospherics near 27 kHz. 34,622 reports, 1969-2010. Attribute: `importance`. Each event is one station's report of the ionosphere's response to a solar flare, so a flare appears once for each station that reported it. The event runs from the start to the end of the disturbance, to the minute, with `peak_time` its maximum; an end or maximum earlier than the start is on the next day, and a report without an end is a point. A time can be qualified (`begin_qualifier`, `end_qualifier`, `peak_qualifier`): after, before or uncertain. Other attributes: `station`, the reporting station's code (NCEI's station list: https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/documentation/stations_sudden-ionospheric-distrubances_reports.pdf); `transmitter`, the call letters and frequency of the monitored transmitter; `definiteness`, the observer's confidence in the event from 0 to 5. Importance runs from 1- (weakest) to 3+ (strongest). Some lines, mostly before 1990, do not fit the published columns: such a report keeps its line as `report`, with the cells that still read. A line repeated word for word is kept once; reports sharing a day, start, station and transmitter are numbered. Read from NCEI's yearly files, 1969 to 2014, when the archive ends; the 1958-1968 files, in another layout, are in the 1958-1968 list beside this one.",
        credit: SID_CREDIT,
        url: SID_URL,
        files: Files::Together(&SID_FILES),
        read: sid_reports,
        part: "sea",
    },
    List {
        key: "noaa-sid-spa",
        folder: SID_FOLDER,
        name: "Sudden phase anomalies, station reports 1969-2011 (NOAA SID)",
        about: "Sudden phase anomalies (SPA): phase shifts of VLF or LF transmissions reflected by the lower ionosphere. 98,824 reports, 1969-2011. Attribute: `phase_shift_deg`, the phase change in degrees, positive or negative. Each event is one station's report of the ionosphere's response to a solar flare, so a flare appears once for each station that reported it. The event runs from the start to the end of the disturbance, to the minute, with `peak_time` its maximum; an end or maximum earlier than the start is on the next day, and a report without an end is a point. A time can be qualified (`begin_qualifier`, `end_qualifier`, `peak_qualifier`): after, before or uncertain. Other attributes: `station`, the reporting station's code (NCEI's station list: https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/documentation/stations_sudden-ionospheric-distrubances_reports.pdf); `transmitter`, the call letters and frequency of the monitored transmitter; `definiteness`, the observer's confidence in the event from 0 to 5. Importance runs from 1- (weakest) to 3+ (strongest). Some lines, mostly before 1990, do not fit the published columns: such a report keeps its line as `report`, with the cells that still read. A line repeated word for word is kept once; reports sharing a day, start, station and transmitter are numbered. Read from NCEI's yearly files, 1969 to 2014, when the archive ends; the 1958-1968 files, in another layout, are in the 1958-1968 list beside this one.",
        credit: SID_CREDIT,
        url: SID_URL,
        files: Files::Together(&SID_FILES),
        read: sid_reports,
        part: "spa",
    },
    List {
        key: "noaa-sid-ses",
        folder: SID_FOLDER,
        name: "Sudden enhancements of signal strength, station reports 1969-2014 (NOAA SID)",
        about: "Sudden enhancements of signal strength (SES): rises in the field strength of extremely stable VLF transmissions (5 to 50 kHz), on narrow-band receivers. 134,372 reports, 1969-2014. Attribute: `importance`. Each event is one station's report of the ionosphere's response to a solar flare, so a flare appears once for each station that reported it. The event runs from the start to the end of the disturbance, to the minute, with `peak_time` its maximum; an end or maximum earlier than the start is on the next day, and a report without an end is a point. A time can be qualified (`begin_qualifier`, `end_qualifier`, `peak_qualifier`): after, before or uncertain. Other attributes: `station`, the reporting station's code (NCEI's station list: https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/documentation/stations_sudden-ionospheric-distrubances_reports.pdf); `transmitter`, the call letters and frequency of the monitored transmitter; `definiteness`, the observer's confidence in the event from 0 to 5. Importance runs from 1- (weakest) to 3+ (strongest). Some lines, mostly before 1990, do not fit the published columns: such a report keeps its line as `report`, with the cells that still read. A line repeated word for word is kept once; reports sharing a day, start, station and transmitter are numbered. Read from NCEI's yearly files, 1969 to 2014, when the archive ends; the 1958-1968 files, in another layout, are in the 1958-1968 list beside this one.",
        credit: SID_CREDIT,
        url: SID_URL,
        files: Files::Together(&SID_FILES),
        read: sid_reports,
        part: "ses",
    },
    List {
        key: "noaa-sid-sfd",
        folder: SID_FOLDER,
        name: "Sudden frequency deviations, station reports 1969-2013 (NOAA SID)",
        about: "Sudden frequency deviations (SFD): sudden rises, then decays, of the received frequency of HF waves reflected from the E and F1 layers. 1,812 reports, 1969-2013. Attribute: `frequency_shift_hz`, the Doppler shift in hertz (the files write tenths of a hertz). Each event is one station's report of the ionosphere's response to a solar flare, so a flare appears once for each station that reported it. The event runs from the start to the end of the disturbance, to the minute, with `peak_time` its maximum; an end or maximum earlier than the start is on the next day, and a report without an end is a point. A time can be qualified (`begin_qualifier`, `end_qualifier`, `peak_qualifier`): after, before or uncertain. Other attributes: `station`, the reporting station's code (NCEI's station list: https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/documentation/stations_sudden-ionospheric-distrubances_reports.pdf); `transmitter`, the call letters and frequency of the monitored transmitter; `definiteness`, the observer's confidence in the event from 0 to 5. Importance runs from 1- (weakest) to 3+ (strongest). Some lines, mostly before 1990, do not fit the published columns: such a report keeps its line as `report`, with the cells that still read. A line repeated word for word is kept once; reports sharing a day, start, station and transmitter are numbered. Read from NCEI's yearly files, 1969 to 2014, when the archive ends; the 1958-1968 files, in another layout, are in the 1958-1968 list beside this one.",
        credit: SID_CREDIT,
        url: SID_URL,
        files: Files::Together(&SID_FILES),
        read: sid_reports,
        part: "sfd",
    },
    List {
        key: "noaa-early-sid-1958-1968",
        folder: SID_FOLDER,
        name: "Sudden ionospheric disturbances, reports 1958-1968 (NOAA SID)",
        about: "Sudden ionospheric disturbances reported from 1958 to 1968, the years before NCEI's yearly files follow their published format: 14,303 reports. Each event is one line of the files: the event runs from its start to its end, to the minute, with `peak_time` its maximum; an end or maximum earlier than the start is on the next day, and a report without an end is a point. A time can be qualified (`begin_qualifier`, `end_qualifier`, `peak_qualifier`): after, before or uncertain. NCEI documents only the 1969 layout, and these files use others: up to 1964 a line often sums up several stations' observations of one event, their codes listed after the values; from 1965 the transmitters and stations follow, with their values, in parentheses. So only the times are read everywhere, and from 1965 the `kind` when exactly one of the 1969 format's columns for a kind is filled: swf (short wave fadeout), scna (sudden cosmic noise absorption), sea (sudden enhancement of atmospherics), spa (sudden phase anomaly) or ses (sudden enhancement of signal strength). Every report keeps its line, unread, as `report`, with the lines starting with `K` that repeat its times to carry more of its text. Lines without a start time continue a report that the files' sorting moved away from it; they are left out. Reports sharing a day and start are numbered. Read from NCEI's yearly files, 1958 to 1968; the 1969-2014 reports are in the per-kind lists beside this one.",
        credit: SID_CREDIT,
        url: SID_URL,
        files: Files::Remote(&SID_EARLY_FILES),
        read: sid_early_reports,
        part: "",
    },
    List {
        key: "wind-bow-shock-crossings-martinovic",
        folder: "Literature/Earth",
        name: "Wind bow shock crossings, 1995-2004 (Martinovic)",
        about: "The 644 crossings of Earth's bow shock by Wind from 1 August 1995 to 27 April 2004, found by eye on the radio, magnetic field and plasma data of each of Wind's 70 passes through the shock region; each pass has an inbound and an outbound leg, with 1 to 65 crossings. Each event is one crossing, a moment to 0.1 s. Attributes: `pass` (1-70); `leg`, inbound or outbound; `crossing`, entry (from the solar wind into the magnetosheath) or exit; and Wind's position x_gsm_re, y_gsm_re and z_gsm_re (GSM, Earth radii). `tail` marks the 21 crossings of 11 legs that lie 10 to 44 Earth radii inside the model bow shock, down the tail: the authors say they may be magnetopause or lobe boundaries rather than bow shock crossings, keep them, and leave them out of the paper's fits. Release 1.2.1 corrected six legs (644 crossings, from 635). Read on each run from the per-crossing positions file of release 1.2.1 in the authors' repository.",
        credit: "Martinovic (2026), Wind Bow Shock Database, v1.2.1, https://github.com/MihailoMartinovic/Wind_Bow_Shock_database (licence MIT); earlier release on Zenodo, https://doi.org/10.5281/zenodo.20470624. Wind data from NASA CDAWeb; OMNI2 from NASA SPDF; Wind ephemeris from SSCWeb.",
        url: "https://github.com/MihailoMartinovic/Wind_Bow_Shock_database",
        files: Files::Remote(&[
            "https://raw.githubusercontent.com/MihailoMartinovic/Wind_Bow_Shock_database/v1.2.1/database_files/crossing_distances_v2.csv",
        ]),
        read: wind_bow_shock,
        part: "",
    },
    List {
        key: "steve-ground-imagers-zhang",
        folder: "Literature/Earth",
        name: "STEVE events seen by ground imagers, 2008-2018 (Zhang et al. 2024)",
        about: "34 events of STEVE (Strong Thermal Emission Velocity Enhancement), the narrow subauroral arc, seen by ground-based imagers in visible light from 2008 to 2018, as Zhang et al. (2024) list them to compare with the few STEVEs a far-ultraviolet imager catches (3 in DMSP/SSUSI images over the same years, in the list beside this one). Each event is a moment, to the minute. The table gives no imager, station or source per event. Its order is kept: 2017-08-20 follows 2017-09-27. Converted once from Table 3 of the paper.",
        credit: "Zhang, Gallardo-Lacourt, Paxton, Erickson, Hairston and Coley (2024), STEVE Events With FUV Emissions, JGR Space Physics 129, e2023JA032017, https://doi.org/10.1029/2023JA032017, Table 3; copyright AGU (no open licence): the event times and values are given here with this citation. In case of doubt, ask the authors.",
        url: "https://doi.org/10.1029/2023JA032017",
        files: Files::Kept(include_str!("data/zhang_2024_steve_ground.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "steve-dmsp-ssusi-fuv-zhang",
        folder: "Literature/Earth",
        name: "STEVE events seen in far ultraviolet by DMSP/SSUSI, 2008-2016 (Zhang et al. 2024)",
        about: "The 3 STEVE events (Strong Thermal Emission Velocity Enhancement) that a careful search of DMSP SSUSI images from 2008 to 2018 found in far ultraviolet (O 135.6 nm and N2 LBH), with coincident SSJ particle and SSIES ion drift data: high ion drift speed, low ion density and no energetic particle precipitation. Each event is a moment, to the minute, the time of the DMSP F17 pass. Attributes, from OMNI: the IMF imf_bx_nt, imf_by_nt and imf_bz_nt (nT), the solar wind velocity vx_km_s (km/s) and dynamic pressure pressure_npa (nPa), and the AE and SymH indices (nT). Converted once from Table 4 of the paper.",
        credit: "Zhang, Gallardo-Lacourt, Paxton, Erickson, Hairston and Coley (2024), STEVE Events With FUV Emissions, JGR Space Physics 129, e2023JA032017, https://doi.org/10.1029/2023JA032017, Table 4; copyright AGU (no open licence): the event times and values are given here with this citation. In case of doubt, ask the authors.",
        url: "https://doi.org/10.1029/2023JA032017",
        files: Files::Kept(include_str!("data/zhang_2024_steve_ssusi.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "polar-uvi-auroral-breakups-liou",
        folder: "Literature/Earth",
        name: "Auroral breakups in Polar UVI images, 1996-2000 and 2007 (Liou 2010)",
        about: "2,539 auroral breakups (substorm onsets) seen in the Polar Ultraviolet Imager's global images: 2,003 in the northern hemisphere from March 1996 to February 2000, and 536 in the southern hemisphere in 2007. Each event runs over the two times the list gives for the breakup, time1 to time2: mostly one image (27 to 37 s), sometimes a few images, up to an hour. Attributes: the breakup's magnetic latitude mlat_deg and geographic latitude and longitude glat_deg and glon_deg (deg, negative latitudes in the south), and its magnetic local time mlt_h (h; the list gives it in degrees, divided here by 15). Typing slips of the supplement are read as meant: decimal commas, `64/0` (64.0), `311 1` (311.1), and a time pair without its hyphen. For 8 breakups time2 is before time1, more than an hour after it or unreadable (`06-652`): the event is then a moment at time1, with time2 as written in `time2_as_written`. Converted once from Data Set S1 of the paper.",
        credit: "Liou (2010), Polar Ultraviolet Imager observation of auroral breakup, JGR Space Physics 115, A12219, https://doi.org/10.1029/2010JA015578, Data Set S1; copyright AGU (no open licence): the event times and values are given here with this citation. In case of doubt, ask the author.",
        url: "https://doi.org/10.1029/2010JA015578",
        files: Files::Kept(include_str!("data/liou_2010_polar_uvi_onsets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "sml-substorm-onsets-ohtani",
        folder: "Literature/Earth",
        name: "Substorm onsets from the SuperMAG SML index, 1995-2018 (Ohtani and Gjerloev 2020)",
        about: "14,777 substorm onsets found in the SuperMAG SML auroral electrojet index from 1995 to 2018, with the technique of the appendix of Ohtani and Gjerloev (2020), who use them to revisit midlatitude positive bays and the substorm current wedge. Each event is an onset, a moment to the minute. SuperMAG also serves this list behind a login; this is the copy published with the paper. Converted once from Table S1 of the Supporting Information.",
        credit: "Ohtani and Gjerloev (2020), Is the Substorm Current Wedge an Ensemble of Wedgelets?: Revisit to Midlatitude Positive Bays, JGR Space Physics 125, e2020JA027902, https://doi.org/10.1029/2020JA027902, Supporting Information Table S1; copyright AGU (no open licence): the event times are given here with this citation. Data source: SuperMAG (Gjerloev 2012, https://doi.org/10.1029/2012JA017683; SML index, Newell and Gjerloev 2011, https://doi.org/10.1029/2011JA016779); acknowledge the SuperMAG collaborators, https://supermag.jhuapl.edu/info/?page=acknowledgement. In case of doubt, ask the authors.",
        url: "https://doi.org/10.1029/2020JA027902",
        files: Files::Kept(include_str!("data/ohtani_2020_sml_substorm_onsets.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "spacecraft-radial-alignments-telloni",
        folder: "Literature/Heliosphere",
        name: "Radial alignments of inner heliospheric spacecraft, 1976-2029 (Telloni 2023)",
        about: "256 radial alignments of inner heliospheric spacecraft, 1976 to 2029, as listed by Telloni (2023) in his review of studies of how solar wind turbulence evolves with distance from the Sun. The table's caption: “List of radial alignments between past and current inner heliospheric missions. Line-ups with a radial separation of less than about 0.05 au are not reported, as rather considered satellite conjunctions. Pay attention to radial alignments with SO starting February 2025, since the spacecraft will periodically lift off the ecliptic plane, potentially thereby precluding the line-up (Elliott et al., 2003 showed, however, that as long as the latitude separation of aligned probes is less than 15°, they usually observe the same flow structures). “Earth” stands for L1-orbiting space observatories.” Each event is the day of the alignment, from midnight to midnight. Attributes: `spacecraft_1` and `spacecraft_2`, as the table names them (Helios 1 and 2, MESSENGER, VEX for Venus Express, STEREO-A and -B, PSP for Parker Solar Probe, SO for Solar Orbiter, BC for BepiColombo, Earth); `studied_in`, the studies of turbulence that used the alignment, when the table cites any. The paper went online on 29 December 2022, so the 88 alignments from 2023 on were predicted from the planned orbits: `predicted` marks them. Converted once from Table 1 of the paper.",
        credit: "Telloni (2023), Spacecraft radial alignments for investigations of the evolution of solar wind turbulence: A review, Journal of Atmospheric and Solar-Terrestrial Physics 242, 105999, https://doi.org/10.1016/j.jastp.2022.105999, Table 1; copyright Elsevier (no open licence): the alignment dates are given here with this citation. In case of doubt, ask the author.",
        url: "https://doi.org/10.1016/j.jastp.2022.105999",
        files: Files::Kept(include_str!("data/telloni_2023_radial_alignments.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "solar-wind-swslow-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Slow solar wind, 1976-2024 (Yermolaev et al.)",
        about: "Slow solar wind streams. 7,838 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "SWslow",
    },
    List {
        key: "solar-wind-swfast-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Fast solar wind, 1976-2024 (Yermolaev et al.)",
        about: "Fast solar wind streams, from coronal holes. 3,430 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "SWfast",
    },
    List {
        key: "solar-wind-hcs-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Heliospheric current sheet, 1976-2024 (Yermolaev et al.)",
        about: "Crossings of the heliospheric current sheet, with the plasma sheet around it. 3,294 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "HCS",
    },
    List {
        key: "solar-wind-cir-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Corotating interaction regions, 1976-2024 (Yermolaev et al.)",
        about: "Corotating interaction regions: the compressed region where a fast stream runs into the slow wind ahead of it. 1,517 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "CIR",
    },
    List {
        key: "solar-wind-rare-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Rarefaction regions, 1976-2024 (Yermolaev et al.)",
        about: "Rarefaction regions: the expanding region where a fast stream runs away from the slow wind behind it. 94 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "Rare",
    },
    List {
        key: "solar-wind-sheath-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Sheaths before ejecta, 1976-2024 (Yermolaev et al.)",
        about: "Sheaths: the compressed region ahead of an interplanetary CME (ejecta or magnetic cloud). 1,090 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "SHE",
    },
    List {
        key: "solar-wind-ejecta-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Ejecta, 1976-2024 (Yermolaev et al.)",
        about: "Ejecta: interplanetary CMEs that are not magnetic clouds. 1,885 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "EJE",
    },
    List {
        key: "solar-wind-mc-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Magnetic clouds, 1976-2024 (Yermolaev et al.)",
        about: "Magnetic clouds: interplanetary CMEs with a large, smoothly rotating field and a low proton temperature. 249 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "MC",
    },
    List {
        key: "solar-wind-shock-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Interplanetary shocks, 1976-2024 (Yermolaev et al.)",
        about: "Interplanetary shocks: forward shocks, usually ahead of a sheath or a CIR. 2,340 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "IS",
    },
    List {
        key: "solar-wind-reverse-shock-yermolaev",
        folder: YERMOLAEV_FOLDER,
        name: "Reverse shocks, 1976-2024 (Yermolaev et al.)",
        about: "Reverse shocks, usually behind a CIR. 1,106 intervals, 1976-2024. Found by the authors in the hourly OMNI data from the solar wind parameters and their thresholds, each interval checked by eye; the catalogue splits the whole time into intervals of its types, from which this list holds one. Each event runs from its first hour to the end of its last. `uncertain` marks an interval the authors flagged with `?`. Hours without data are another type, not read. The paper covers 1976-2000; the authors have extended the catalogue a year at a time since. Read on each run from the authors' yearly files.",
        credit: YERMOLAEV,
        url: YERMOLAEV_URL,
        files: Files::Together(&YERMOLAEV_FILES),
        read: yermolaev_types,
        part: "ISa",
    },
    List {
        key: "mms-dayside-edrs-webster",
        folder: "Literature/Earth",
        name: "Dayside electron diffusion regions seen by MMS, 2015-2017 (Webster et al. 2018)",
        about: "The 32 electron diffusion region (EDR) or near-EDR encounters of MMS at the dayside magnetopause in Webster et al. (2018), Table 1, 19 September 2015 to 27 January 2017. Each event is the encounter's central time, as the table gives it to the second; every quantity is computed over 4 s around it (plus or minus 2 s) for each spacecraft, then averaged over the four. `event` is the paper's name (A01 to A13 in phase 1a, B14 to B32 in phase 1b); `previously_reported` marks the 11 events published before; `mms3_data_outage` is true for B26. Attributes: the MMS centroid's position in GSM (`x_gsm_re`, `y_gsm_re`, `z_gsm_re`, Earth radii), `separation_km`, the maximum electron and ion gyroradii (km), `avg_ne_cm3`, the average and maximum current density and the maximum GSM y-current (uA/m2), `min_b_nt`, the maximum parallel electric field (mV/m; the table writes mV*m^-2), `avg_te_ev`, the minimum and maximum Te parallel/perpendicular ratios, the average, maximum and integrated j.E' (nW/m3; the integral is over the longest run of 30 ms intervals above 2 nW/m3, 0 when none), and the average and maximum agyrotropy sqrt(Qe) (points with ne below 5 cm-3 left out). Typed once from the table, which the arXiv copy (1712.09866) gives only as an image, and checked against the 16 events Wang, Fu and Cao (2026) take from it. 20 of these events are also in the MMS EDR list of Lenouvel et al.",
        credit: "Webster, Burch, Reiff, Daou, Genestreti, Graham, Torbert, Ergun, et al. (2018), Magnetospheric Multiscale Dayside Reconnection Electron Diffusion Region Events, Journal of Geophysical Research: Space Physics 123, 4858-4878, https://doi.org/10.1029/2018JA025245, licence CC BY-NC-ND 4.0 (values with the citation). In case of doubt, ask the authors.",
        url: "https://doi.org/10.1029/2018JA025245",
        files: Files::Kept(include_str!("data/webster_2018_mms_edrs.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-edr-xlines-wang",
        folder: "Literature/Earth",
        name: "Dayside EDR encounters with a captured X-line, MMS, 2015-2017 (Wang, Fu and Cao 2026)",
        about: "The 16 dayside magnetopause electron diffusion region (EDR) encounters of Wang, Fu and Cao (2026), Table 1, 19 September 2015 to 27 January 2017, selected from Webster et al. (2018) because each has more than 40 reliable FOTE reconstructions, a sign that the reconnection X-line was inside the MMS tetrahedron. Each event is the encounter's central time; the quantities are computed over 4 s around it (plus or minus 2 s). `event` is the paper's number and `webster_event` the name of the same event in Webster et al. (2018). Attributes: the MMS centroid in GSM (`x_gsm_re`, `y_gsm_re`, `z_gsm_re`, Earth radii), `separation_km`, `min_b_nt`, `avg_ne_cm3`, `avg_te_ev`, `max_j_ua_m2` (uA/m2) and `reliable_fote_reconstructions`. Converted once from the article's table; event 2's X position, printed 9..23, is read as 9.23, Webster's 9.231.",
        credit: "Wang, Fu and Cao (2026), Fundamental Understanding of Magnetic Reconnection via Spiral CT Scan. IX. Statistics of Ion Velocity and Electron Velocity, The Astrophysical Journal 1010, 212, https://doi.org/10.3847/1538-4357/aea40b, licence CC BY 4.0.",
        url: "https://doi.org/10.3847/1538-4357/aea40b",
        files: Files::Kept(include_str!("data/wang_2026_mms_edr_xlines.csv")),
        read: kept_table,
        part: "",
    },
    List {
        key: "mms-edr-nulls-fu",
        folder: "Literature/Earth",
        name: "Possible dayside EDRs searched for magnetic nulls, MMS, 2015-2016 (Fu et al. 2019)",
        about: "The 12 possible electron diffusion region (EDR) events of MMS's first magnetopause phase, 8 September 2015 to 7 February 2016, in which Fu et al. (2019) looked for magnetic nulls with the FOTE method and found radial nulls (X-lines) in all of them; the events were first suggested as diffusion regions by Fuselier et al. (2017). Each event is the interval of Table 1, mostly 2 s. Attributes: `guide_field_nt`, missing for the five events without a guide field; `ion_inertial_length_km`, a hybrid ion inertial length from the Cassak and Shay (2007) scaling, with Fuselier et al.'s densities; the spacecraft separation and the smallest null-to-spacecraft distance, in km and in ion inertial lengths; `webster_event`, the name of the same event in Webster et al. (2018) when its time falls inside the interval. Three intervals sit minutes from an event of Webster et al. and of Lenouvel et al. on the same day and may be misprints: 1 November 2015 15:07:06 (others 15:08:06), 6 December 2015 23:32:30 (others 23:38:31) and 7 February 2016 20:33:34 (others 20:23:35); they are kept as printed and not linked. The 8 December 2015 interval is printed 11:20:43-11:21:45, a minute long where the others last 2 s; also kept as printed. Converted once from the article's table.",
        credit: "Fu, Cao, Cao, Wang, Vaivads, Khotyaintsev, Burch and Huang (2019), Evidence of Magnetic Nulls in Electron Diffusion Region, Geophysical Research Letters 46, 48-54, https://doi.org/10.1029/2018GL080449, (c) American Geophysical Union, free to read (values with the citation). In case of doubt, ask the authors.",
        url: "https://doi.org/10.1029/2018GL080449",
        files: Files::Kept(include_str!("data/fu_2019_mms_edr_nulls.csv")),
        read: kept_table,
        part: "",
    },
];

/// Every list: those read from their own sources, then those VizieR keeps.
fn lists() -> impl Iterator<Item = &'static List> {
    LISTS.iter().chain(&vizier::LISTS)
}

/// A UTC time from its calendar parts; the second may carry a fraction.
fn utc(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: f64) -> Option<Timestamp> {
    let month = time::Month::try_from(month).ok()?;
    on_day(
        time::Date::from_calendar_date(year, month, day).ok()?,
        hour,
        minute,
        second,
    )
}

/// A UTC time from its year, day of the year and clock.
fn utc_doy(year: i32, doy: u16, hour: u8, minute: u8, second: f64) -> Option<Timestamp> {
    on_day(
        time::Date::from_ordinal_date(year, doy).ok()?,
        hour,
        minute,
        second,
    )
}

/// A second outside 0-60 counts from the minute: MESSENGER's lists write 18:29:59.8 as
/// `18 30 -0.2`, rounding.
fn on_day(date: time::Date, hour: u8, minute: u8, second: f64) -> Option<Timestamp> {
    if !(-60.0..120.0).contains(&second) || hour > 23 || minute > 59 {
        return None;
    }
    let midnight = date.midnight().assume_utc().unix_timestamp_nanos();
    let clock = i128::from(hour) * 3_600_000_000_000
        + i128::from(minute) * 60_000_000_000
        + (second * 1e6).round() as i128 * 1_000;
    Timestamp::from_unix_nanos(i64::try_from(midnight + clock).ok()?)
}

fn number<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("bad {what}: {text:?}"))
}

/// The value of a cell, a number when it reads as one; nothing for a missing one.
pub(super) fn value(text: &str) -> Option<Value> {
    let text = text.trim();
    (!catcsv::missing(text))
        .then(|| catcsv::number_or_text(text))
        .flatten()
}

/// Puts each (name, cell) that holds a value into the attributes.
fn keep<'a>(
    attributes: &mut Map<String, Value>,
    cells: impl IntoIterator<Item = (&'a str, &'a str)>,
) {
    for (name, cell) in cells {
        if let Some(value) = value(cell) {
            attributes.insert(name.to_owned(), value);
        }
    }
}

fn point(id: String, at: Timestamp, attributes: Map<String, Value>) -> Item {
    Item {
        id,
        start: at,
        stop: at,
        attributes,
    }
}

/// Juno's crossings: `;`-separated with a header, a date `2016/06/25` and a time `21:20`.
fn juno_crossings(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const KEPT: [(&str, &str); 10] = [
        ("In/Out", "direction"),
        ("Notes", "notes"),
        ("x (JSS)", "x_jss_rj"),
        ("y (JSS)", "y_jss_rj"),
        ("z (JSS)", "z_jss_rj"),
        ("r (IAU)", "r_rj"),
        ("Dynamic Pressure (nPa)", "pdyn_npa"),
        (
            "Magnetopause Standoff Distance (Jovian radius)",
            "mp_standoff_rj",
        ),
        (
            "Bow Shock Standoff Distance (Jovian radius)",
            "bs_standoff_rj",
        ),
        ("Day of Year", "day_of_year"),
    ];
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(b';')
        .from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    let column = |name: &str| headers.iter().position(|header| header.trim() == name);
    let (Some(id), Some(date), Some(clock)) = (
        column("#"),
        column("Date (year/month/day)"),
        column("Time (HH:MM)"),
    ) else {
        return Err("the crossings file lacks its id, date or time column".to_owned());
    };
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let cell = |index: usize| record.get(index).unwrap_or("").trim();
            let at = juno_time(cell(date), cell(clock))
                .ok_or_else(|| format!("{}: bad date or time", cell(id)))?;
            let mut attributes = Map::new();
            keep(
                &mut attributes,
                KEPT.iter()
                    .filter_map(|(header, name)| Some((*name, cell(column(header)?)))),
            );
            Ok(point(cell(id).to_owned(), at, attributes))
        })
        .collect()
}

fn juno_time(date: &str, clock: &str) -> Option<Timestamp> {
    let mut day = date.split('/').map(str::parse::<u32>);
    let (year, month, day) = (day.next()?.ok()?, day.next()?.ok()?, day.next()?.ok()?);
    let (hour, minute) = clock.split_once(':')?;
    utc(
        i32::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
        hour.parse().ok()?,
        minute.parse().ok()?,
        0.0,
    )
}

/// Cassini's crossings of one `boundary`: `Year DOY Hour MIN Type Dir X Y Z`, whitespace
/// separated; the file's other types (data gaps, `DG`) are not crossings. A position of
/// `0 0 0` is none.
fn cassini_crossings(text: &str, boundary: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .skip(1)
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|cells| cells.get(4) == Some(&boundary))
        .map(|cells| {
            let [year, doy, hour, minute, _, direction, ..] = cells[..] else {
                return Err(format!("short line: {cells:?}"));
            };
            let at = utc_doy(
                number(year, "year")?,
                number(doy, "day")?,
                number(hour, "hour")?,
                number(minute, "minute")?,
                0.0,
            )
            .ok_or_else(|| format!("bad time: {cells:?}"))?;
            let mut attributes = Map::new();
            let direction = match direction {
                "I" => "in",
                "O" => "out",
                other => other,
            };
            attributes.insert("direction".to_owned(), Value::from(direction));
            let position = &cells[6..cells.len().min(9)];
            if position.len() == 3
                && position
                    .iter()
                    .any(|cell| cell.parse::<f64>().is_ok_and(|v| v != 0.0))
            {
                keep(
                    &mut attributes,
                    ["x_rs", "y_rs", "z_rs"]
                        .into_iter()
                        .zip(position.iter().copied()),
                );
            }
            let id = format!("{year}-{doy}-{hour}{minute}-{boundary}-{direction}");
            Ok(point(id, at, attributes))
        })
        .collect()
}

/// MESSENGER's crossings: the first crossing's year, month, day, hour, minute and second,
/// the last one's, the boundary's code and `s`ingle or `m`ultiple. The two times of a single
/// crossing can differ by rounding, in either order.
fn messenger_crossings(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.split_whitespace().collect();
            let time = |at: usize| -> Result<Timestamp, String> {
                let part = |offset: usize| cells.get(at + offset).copied().unwrap_or("");
                utc(
                    number(part(0), "year")?,
                    number(part(1), "month")?,
                    number(part(2), "day")?,
                    number(part(3), "hour")?,
                    number(part(4), "minute")?,
                    number(part(5), "second")?,
                )
                .ok_or_else(|| format!("bad time in {line:?}"))
            };
            let (first, last) = (time(0)?, time(6)?);
            let mut attributes = Map::new();
            let crossing = match cells.get(13) {
                Some(&"s") => "single",
                Some(&"m") => "multiple",
                _ => return Err(format!("no crossing kind in {line:?}")),
            };
            attributes.insert("crossing".to_owned(), Value::from(crossing));
            let id = cells[..6].join("-");
            Ok(Item {
                id,
                start: first.min(last),
                stop: first.max(last),
                attributes,
            })
        })
        .collect()
}

/// A year of AKR bursts, in TFCat: a GeoJSON feature per burst, outlined in time (unix
/// seconds) and frequency (kHz), with Wind's mean position as properties.
fn akr_bursts(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const KEPT: [(&str, &str); 7] = [
        ("LT_gse", "lt_gse_h"),
        ("radius", "radius_re"),
        ("lat_gse", "lat_gse_deg"),
        ("lon_gse", "lon_gse_deg"),
        ("x_gse", "x_gse_re"),
        ("y_gse", "y_gse_re"),
        ("z_gse", "z_gse_re"),
    ];
    let collection: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let features = collection["features"].as_array().ok_or("no features")?;
    features
        .iter()
        .map(|feature| {
            let mut corners = Vec::new();
            vertices(&feature["geometry"]["coordinates"], &mut corners);
            let times = corners.iter().map(|(time, _)| *time);
            let frequencies = corners.iter().map(|(_, frequency)| *frequency);
            let (Some(first), Some(last)) =
                (times.clone().reduce(f64::min), times.reduce(f64::max))
            else {
                return Err(format!("burst {} has no outline", feature["id"]));
            };
            let at = |seconds: f64| {
                Timestamp::from_unix_nanos((seconds * 1e6).round() as i64 * 1_000)
                    .ok_or_else(|| format!("bad time {seconds}"))
            };
            let mut attributes = Map::new();
            if let (Some(low), Some(high)) = (
                frequencies.clone().reduce(f64::min),
                frequencies.reduce(f64::max),
            ) {
                attributes.insert("f_min_khz".to_owned(), Value::from(low));
                attributes.insert("f_max_khz".to_owned(), Value::from(high));
            }
            for (property, name) in KEPT {
                if let Some(number) = feature["properties"][property].as_f64() {
                    attributes.insert(name.to_owned(), Value::from(number));
                }
            }
            let start = at(first)?;
            Ok(Item {
                id: format!("{}", (first * 1e6).round() as i64),
                start,
                stop: at(last)?,
                attributes,
            })
        })
        .collect()
}

/// Every (time, frequency) pair of a GeoJSON coordinate array, however deeply nested.
fn vertices(coordinates: &Value, into: &mut Vec<(f64, f64)>) {
    match coordinates.as_array().map(Vec::as_slice) {
        Some([Value::Number(time), Value::Number(frequency), ..]) => {
            if let (Some(time), Some(frequency)) = (time.as_f64(), frequency.as_f64()) {
                into.push((time, frequency));
            }
        }
        Some(nested) => nested.iter().for_each(|inner| vertices(inner, into)),
        None => {}
    }
}

/// One row of TUMS's export.
#[derive(serde::Deserialize)]
struct TumsRow {
    #[serde(rename = "Date")]
    date: String,
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "Mission")]
    mission: String,
    #[serde(rename = "Planet")]
    planet: String,
    #[serde(rename = "Reference")]
    reference: String,
    #[serde(rename = "Doi")]
    doi: String,
}

impl TumsRow {
    /// The whole row: TUMS gives no key of its own.
    fn id(&self) -> String {
        [
            &self.date,
            &self.kind,
            &self.mission,
            &self.planet,
            &self.reference,
            &self.doi,
        ]
        .map(String::as_str)
        .join("|")
    }

    /// The `part` of the list that takes it: its planet and type's own, else its planet's
    /// other structures.
    fn part<'a>(&self, parts: &[&'a str]) -> Option<&'a str> {
        let own = format!("{}:{}", self.planet, self.kind);
        let other = format!("{}:*", self.planet);
        let find = |wanted: &str| parts.iter().copied().find(|part| *part == wanted);
        find(&own).or_else(|| find(&other))
    }
}

/// TUMS's missions as their teams write them.
const TUMS_MISSIONS: [(&str, &str); 4] = [
    ("Maven", "MAVEN"),
    ("Messenger", "MESSENGER"),
    ("Themis", "THEMIS"),
    ("VEX", "Venus Express"),
];

/// TUMS's export: one structure per row, `Date` (UT, `1988-07-22 14:18:00.00`), `Type`,
/// `Mission`, `Planet`, `Reference` and `Doi`. `part` is `Planet:Type`, or `Planet:*` for the
/// planet's types no list of their own takes. A row no list takes fails the read, so a new
/// type or planet at TUMS shows instead of being dropped; a repeated row counts once.
fn tums(text: &str, part: &str) -> Result<Vec<Item>, String> {
    let parts: Vec<&str> = LISTS
        .iter()
        .filter(|list| list.key.starts_with("tums-"))
        .map(|list| list.part)
        .collect();
    let rows: Vec<TumsRow> = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes())
        .deserialize()
        .collect::<Result<_, _>>()
        .map_err(|error| format!("TUMS export: {error}"))?;
    if let Some(row) = rows.iter().find(|row| row.part(&parts).is_none()) {
        return Err(format!(
            "no TUMS list takes {} at {}: add one",
            row.kind, row.planet
        ));
    }
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter(|row| row.part(&parts) == Some(part))
        .filter(|row| seen.insert(row.id()))
        .map(tums_item)
        .collect()
}

fn tums_item(row: TumsRow) -> Result<Item, String> {
    let at = Timestamp::parse(&format!("{}Z", row.date.replacen(' ', "T", 1)))
        .ok_or_else(|| format!("bad TUMS date {}", row.date))?;
    let mission = TUMS_MISSIONS
        .iter()
        .find(|(given, _)| *given == row.mission)
        .map_or(row.mission.as_str(), |(_, name)| name);
    let mut attributes = Map::new();
    keep(
        &mut attributes,
        [
            ("type", row.kind.as_str()),
            ("mission", mission),
            ("reference", &row.reference),
            ("doi", &row.doi),
        ],
    );
    Ok(point(row.id(), at, attributes))
}

/// SBCross's columns, as their attributes are named; the times, `CME` and its position are
/// read apart.
const SBCROSS_COLUMNS: [(&str, &str); 13] = [
    ("Polarity", "polarity"),
    ("Duration (hours)", "duration_h"),
    ("Thickness (km)", "thickness_km"),
    ("Velocity Avg (km/s)", "speed_avg_km_s"),
    ("Velocity Std (km/s)", "speed_std_km_s"),
    ("Density Avg (cm^-3)", "density_avg_cm3"),
    ("Density Std (cm^-3)", "density_std_cm3"),
    ("Peak Density (cm^-3)", "density_peak_cm3"),
    ("B Field Avg (nT)", "b_avg_nt"),
    ("B Field Std (nT)", "b_std_nt"),
    ("Beta Avg", "beta_avg"),
    ("Beta Std", "beta_std"),
    ("Confidence", "confidence"),
];

/// The SBCross catalogue's CSV: a sector boundary crossing per row, from `Start Time` to `End
/// Time` (UT, to the hour). `CME` (y/n) becomes `cme`, and `CME Position` (b, a, o) where the
/// associated CME lies: before, after or overlapping. An empty cell is left out.
fn sbcross(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut reader = csv::ReaderBuilder::new().from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    let column = |name: &str| {
        headers
            .iter()
            .position(|header| header == name)
            .ok_or_else(|| format!("SBCross has no column {name}"))
    };
    let (start_at, stop_at) = (column("Start Time")?, column("End Time")?);
    let (cme_at, position_at) = (column("CME")?, column("CME Position")?);
    let columns = SBCROSS_COLUMNS
        .iter()
        .map(|(header, name)| Ok((column(header)?, *name)))
        .collect::<Result<Vec<_>, String>>()?;
    let time = |cell: Option<&str>| {
        let cell = cell.unwrap_or_default();
        Timestamp::parse(&format!("{}:00Z", cell.replace(' ', "T")))
            .ok_or_else(|| format!("SBCross: {cell:?} is not a time"))
    };
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let (start, stop) = (time(record.get(start_at))?, time(record.get(stop_at))?);
            let mut attributes = Map::new();
            for (at, name) in &columns {
                if let Some(cell) = record.get(*at).and_then(value) {
                    attributes.insert((*name).to_owned(), cell);
                }
            }
            attributes.insert("cme".into(), Value::Bool(record.get(cme_at) == Some("y")));
            let position = match record.get(position_at) {
                Some("b") => Some("before"),
                Some("a") => Some("after"),
                Some("o") => Some("overlap"),
                _ => None,
            };
            if let Some(position) = position {
                attributes.insert("cme_position".into(), Value::from(position));
            }
            Ok(Item {
                id: record.get(start_at).unwrap_or_default().to_owned(),
                start,
                stop,
                attributes,
            })
        })
        .collect()
}

/// One synodic Carrington rotation, 27.2753 days, in microseconds.
const CARRINGTON_ROTATION_MICROS: i128 = 2_356_585_920_000;

/// WSO's HCS tilt page: a line per Carrington rotation, `CR 1642  1976:05:27 15h` then the
/// radial model's average, northern and southern extent and the classic model's (degrees).
/// A rotation lasts until the next one starts, or one synodic rotation when the next row is
/// not the next rotation (the last one).
fn wso_tilts(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const COLUMNS: [&str; 6] = [
        "r_av_deg", "r_n_deg", "r_s_deg", "l_av_deg", "l_n_deg", "l_s_deg",
    ];
    let rows: Vec<(i64, Timestamp, Map<String, Value>)> = text
        .lines()
        .filter_map(|line| line.strip_prefix("CR "))
        .map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [number, date, hour, values @ ..] = fields.as_slice() else {
                return Err(format!("a WSO tilt row has too few fields: CR {line}"));
            };
            let rotation: i64 = number
                .parse()
                .map_err(|_| format!("CR {line}: not a rotation"))?;
            let at = Timestamp::parse(&format!(
                "{}T{}:00:00Z",
                date.replace(':', "-"),
                hour.trim_end_matches('h')
            ))
            .ok_or_else(|| format!("CR {line}: not a start date"))?;
            if values.len() != COLUMNS.len() {
                return Err(format!("CR {line}: expected {} values", COLUMNS.len()));
            }
            let mut attributes = Map::new();
            attributes.insert("carrington_rotation".into(), Value::from(rotation));
            for (name, value) in COLUMNS.iter().zip(values) {
                let value: f64 = value
                    .parse()
                    .map_err(|_| format!("CR {line}: {value} is not a number"))?;
                attributes.insert((*name).into(), Value::from(value));
            }
            Ok((rotation, at, attributes))
        })
        .collect::<Result<_, String>>()?;
    if rows.is_empty() {
        return Err("no Carrington rotation in the WSO tilt page".to_owned());
    }
    let ends: Vec<Option<Timestamp>> = rows
        .iter()
        .zip(rows.iter().skip(1).map(Some).chain([None]))
        .map(|((rotation, _, _), next)| match next {
            Some((following, at, _)) if *following == rotation + 1 => Some(*at),
            _ => None,
        })
        .collect();
    rows.into_iter()
        .zip(ends)
        .map(|((rotation, start, attributes), end)| {
            let stop = match end {
                Some(end) => end,
                None => {
                    Timestamp::from_unix_micros(start.unix_micros() + CARRINGTON_ROTATION_MICROS)
                        .ok_or_else(|| format!("CR {rotation} ends out of range"))?
                }
            };
            Ok(Item {
                id: format!("CR {rotation}"),
                start,
                stop,
                attributes,
            })
        })
        .collect()
}

/// Richardson's solar wind structures: a header, then rows `year, day of year, hour, minute,
/// type`, separated by commas or tabs, giving when each structure starts; it lasts until the next row, and the type -1 marks
/// where the list ends. `part` is the type of the list's structures. A row repeating the one
/// before it is one structure.
fn richardson_structures(text: &str, part: &str) -> Result<Vec<Item>, String> {
    let mut starts = text
        .lines()
        .skip(1)
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.split([',', '\t']).map(str::trim).collect();
            let [year, day, hour, minute, kind] = cells[..] else {
                return Err(format!("not five fields: {line:?}"));
            };
            let start = utc_doy(
                number(year, "year")?,
                number(day, "day")?,
                number(hour, "hour")?,
                number(minute, "minute")?,
                0.0,
            )
            .ok_or_else(|| format!("bad time in {line:?}"))?;
            match kind {
                "-1" | "0" | "1" | "2" | "3" => Ok((start, kind)),
                _ => Err(format!("unknown structure type in {line:?}")),
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    starts.dedup();
    Ok(starts
        .windows(2)
        .filter(|pair| pair[0].1 == part)
        .map(|pair| Item {
            id: pair[0].0.rfc3339().unwrap_or_default(),
            start: pair[0].0,
            stop: pair[1].0,
            attributes: Map::new(),
        })
        .collect())
}

/// Nguyen et al.'s event lists: a pandas index, `begin`, `end` and `proba`. The index becomes
/// `row`; a row repeating another but for its index is one event.
fn nguyen_events(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut events = timed_csv(text, "begin", "end")?;
    for event in &mut events {
        let row = event.attributes.remove("");
        let probability = event.attributes.remove("proba");
        event.id = format!(
            "{}|{}|{}",
            event.start.rfc3339().unwrap_or_default(),
            event.stop.rfc3339().unwrap_or_default(),
            probability
                .as_ref()
                .map(Value::to_string)
                .unwrap_or_default()
        );
        event
            .attributes
            .extend(row.map(|row| ("row".to_owned(), row)));
        event
            .attributes
            .extend(probability.map(|value| ("probability".to_owned(), value)));
    }
    Ok(events)
}

/// Toy-Edens et al.'s region intervals: `start`, `stop` and `probe`; `region` names the list.
fn toy_edens_regions(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut intervals = timed_csv(text, "start", "stop")?;
    for interval in &mut intervals {
        interval.attributes.remove("region");
    }
    Ok(intervals)
}

/// A table kept in this crate: a header, `start` and `stop` in RFC 3339, then the attributes.
fn kept_table(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    timed_csv(text, "start", "stop")
}

/// Devanandan and Raptis's Geotail BBF intervals: UT `start_time` and `end_time`, and the
/// superposed epoch's zero, kept as a time.
fn geotail_bbfs(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut bbfs = timed_csv(text, "start_time", "end_time")?;
    for bbf in &mut bbfs {
        as_time(&mut bbf.attributes, "zero_epoch_time")?;
    }
    Ok(bbfs)
}

/// How a MAVEN jet column becomes an attribute.
#[derive(Clone, Copy)]
enum MavenCell {
    Text,
    Number,
    Time,
    /// `True` or `False`; blank in the export made before February 2024.
    Flag,
}

/// The MAVEN jet columns kept, as (column, attribute, kind). The seconds of the day repeat
/// the UTC times, `distance_type` follows from `side`, and the README says
/// `background_good_fraction` is a fixed legacy value, not to be used: they are left out.
const MAVEN_JET_COLUMNS: [(&str, &str, MavenCell); 14] = [
    ("event_ID", "event_id", MavenCell::Text),
    ("peak_UTC", "peak_time", MavenCell::Time),
    ("peak_nPa", "peak_npa", MavenCell::Number),
    ("background_nPa", "background_npa", MavenCell::Number),
    ("ratio", "ratio", MavenCell::Number),
    ("MSO_x_Rm", "mso_x_rm", MavenCell::Number),
    ("MSO_y_Rm", "mso_y_rm", MavenCell::Number),
    ("MSO_z_Rm", "mso_z_rm", MavenCell::Number),
    ("side", "side", MavenCell::Text),
    ("distance_Rm", "distance_rm", MavenCell::Number),
    ("member_peak_count", "member_peak_count", MavenCell::Number),
    ("legacy_pass", "legacy_pass", MavenCell::Flag),
    ("native_pass", "native_pass", MavenCell::Flag),
    ("event_pass", "event_pass", MavenCell::Flag),
];

/// A month of Du's MAVEN magnetosheath jets: CSV with a header, one jet per row, from
/// `start_UTC` to `end_UTC`, keyed by its `event_ID`.
fn maven_jets(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    let column = |name: &str| {
        headers
            .iter()
            .position(|header| header == name)
            .ok_or_else(|| format!("no {name} column in the MAVEN jets"))
    };
    let (start_at, stop_at) = (column("start_UTC")?, column("end_UTC")?);
    let kept = MAVEN_JET_COLUMNS
        .iter()
        .map(|(name, attribute, kind)| Ok((column(name)?, *attribute, *kind)))
        .collect::<Result<Vec<_>, String>>()?;
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let time = |at: usize| {
                Timestamp::parse(&record[at]).ok_or_else(|| format!("bad time in {record:?}"))
            };
            let mut attributes = Map::new();
            for (at, attribute, kind) in &kept {
                if let Some(value) = maven_value(*kind, &record[*at])? {
                    attributes.insert((*attribute).to_owned(), value);
                }
            }
            Ok(Item {
                id: record[column("event_ID")?].to_owned(),
                start: time(start_at)?,
                stop: time(stop_at)?,
                attributes,
            })
        })
        .collect()
}

/// Nothing for a blank cell, which the README says is a missing value, not a zero.
fn maven_value(kind: MavenCell, cell: &str) -> Result<Option<Value>, String> {
    if cell.is_empty() {
        return Ok(None);
    }
    let value = match kind {
        MavenCell::Text => Value::from(cell),
        MavenCell::Number => Value::from(number::<f64>(cell, "MAVEN jet number")?),
        MavenCell::Time => Timestamp::parse(cell)
            .and_then(time_value)
            .ok_or_else(|| format!("bad MAVEN jet time {cell:?}"))?,
        MavenCell::Flag => match cell {
            "True" => Value::Bool(true),
            "False" => Value::Bool(false),
            _ => return Err(format!("bad MAVEN jet flag {cell:?}")),
        },
    };
    Ok(Some(value))
}

/// Pöppelwerth et al.'s Cluster jets: `#` comments, then per line the jet's number, the
/// spacecraft, its start, the time of its largest dynamic pressure ratio, its end, and the
/// lowest CIS-HIA quality flag in it (NaN after 2014, when the flags stop).
fn cluster_jets(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    cluster_rows(text, "jet_number", Some("max_ratio_time"))
}

/// Their subsolar magnetosheath intervals: the same lines without a time inside.
fn cluster_magnetosheath(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    cluster_rows(text, "interval_number", None)
}

fn cluster_rows(text: &str, number: &str, inner: Option<&str>) -> Result<Vec<Item>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| cluster_row(line, number, inner))
        .collect()
}

fn cluster_row(line: &str, number_name: &str, inner: Option<&str>) -> Result<Item, String> {
    let cells: Vec<&str> = line.split_whitespace().collect();
    let width = if inner.is_some() { 6 } else { 5 };
    if cells.len() != width {
        return Err(format!(
            "a Cluster row has {} columns, not {width}: {line}",
            cells.len()
        ));
    }
    let time = |cell: &str| {
        Timestamp::parse(&cell.replacen('/', "T", 1))
            .ok_or_else(|| format!("bad Cluster time {cell:?}"))
    };
    // Only C1 and C3 carried a working CIS-HIA, the jets' ion instrument.
    let spacecraft = match cells[1] {
        "1" => "C1",
        "3" => "C3",
        other => return Err(format!("Cluster spacecraft {other:?} in {line}")),
    };
    let start = time(cells[2])?;
    let stop = time(cells[width - 2])?.max(start);
    let mut attributes = Map::new();
    let index: u32 = number(cells[0], number_name)?;
    attributes.insert(number_name.to_owned(), Value::from(index));
    attributes.insert("spacecraft".to_owned(), Value::from(spacecraft));
    if let Some(name) = inner {
        let at = time_value(time(cells[3])?).ok_or_else(|| format!("bad {name} in {line}"))?;
        attributes.insert(name.to_owned(), at);
    }
    let flag = cells[width - 1];
    if flag != "NaN" {
        let flag: u8 = number(flag, "Cluster quality flag")?;
        attributes.insert("quality_flag".to_owned(), Value::from(flag));
    }
    Ok(Item {
        id: format!("{spacecraft}|{}|{}", cells[2], cells[width - 2]),
        start,
        stop,
        attributes,
    })
}

/// Rewrites the attribute `name`, a time as text, in RFC 3339.
fn as_time(attributes: &mut Map<String, Value>, name: &str) -> Result<(), String> {
    if let Some(Value::String(cell)) = attributes.get(name) {
        let at = Timestamp::parse(cell)
            .and_then(time_value)
            .ok_or_else(|| format!("bad {name} {cell:?}"))?;
        attributes.insert(name.to_owned(), at);
    }
    Ok(())
}

/// The PDBM CME-ICME database: each CME from its first LASCO appearance to the ICME's arrival
/// at L1, every column an attribute; -9999 means no value.
fn pdbm_cmes(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    // The file ends with a row of fit results that belongs to no CME: it has no times.
    let cmes: String = text
        .lines()
        .filter(|line| !line.starts_with(','))
        .map(|line| format!("{line}\n"))
        .collect();
    let mut items = timed_csv(&cmes, "LASCO_Start", "Arrival_Date")?;
    for item in &mut items {
        item.attributes
            .retain(|_, value| value.as_f64() != Some(-9999.0));
        as_time(&mut item.attributes, "Start_Date")?;
        as_time(&mut item.attributes, "LASCO_Date")?;
    }
    Ok(items)
}

/// Nair and Holappa's substorms: the growth phase's start and the onset, each a day-first date
/// (`30-11-2023`), an hour and a minute.
fn nair_substorms(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let cell = |at: usize| record.get(at).unwrap_or_default().trim();
            let time = |at: usize| {
                let date: Vec<u16> = cell(at).split('-').filter_map(|n| n.parse().ok()).collect();
                let (hour, minute) = (cell(at + 1).parse().ok(), cell(at + 2).parse().ok());
                match (date.as_slice(), hour, minute) {
                    ([day, month, year], Some(hour), Some(minute)) => utc(
                        i32::from(*year),
                        u8::try_from(*month).ok()?,
                        u8::try_from(*day).ok()?,
                        hour,
                        minute,
                        0.0,
                    ),
                    _ => None,
                }
            };
            let (Some(start), Some(stop)) = (time(0), time(3)) else {
                return Err(format!("bad substorm times in {record:?}"));
            };
            let minutes = (stop.unix_millis() - start.unix_millis()) as f64 / 60_000.0;
            let mut attributes = Map::new();
            attributes.insert("growth_min".into(), Value::from(minutes));
            Ok(Item {
                id: record.iter().collect::<Vec<_>>().join("|"),
                start,
                stop,
                attributes,
            })
        })
        .collect()
}

/// A list of substorm phases, each starting where the one before ends: the last one has no
/// end, so it is a moment.
fn in_phases(phases: Vec<(Timestamp, Map<String, Value>)>) -> Vec<Item> {
    let stops: Vec<Timestamp> = phases
        .iter()
        .skip(1)
        .map(|(at, _)| *at)
        .chain(phases.last().map(|(at, _)| *at))
        .collect();
    phases
        .into_iter()
        .zip(stops)
        .map(|((start, attributes), stop)| Item {
            id: format!(
                "{}|{}",
                start.unix_millis(),
                attributes["phase"].as_str().unwrap_or_default()
            ),
            start,
            stop,
            attributes,
        })
        .collect()
}

fn phase(attributes: &mut Map<String, Value>, name: &str, smu_flag: &str) {
    attributes.insert("phase".into(), Value::from(name));
    attributes.insert("smu_flag".into(), Value::Bool(smu_flag.trim() == "1"));
}

/// SOPHIE's phases (Forsyth et al. 2015): `1990/01/01-05:00:00`, the phase (1 growth,
/// 2 expansion, 3 recovery), the SMU flag, the SML station's MLT and MLAT, and SML's change
/// over the phase and value at its end.
fn sophie(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const NAMES: [(&str, &str); 3] = [("1", "growth"), ("2", "expansion"), ("3", "recovery")];
    const COLUMNS: [(&str, &str); 4] = [
        ("MLT", "mlt_h"),
        ("MLAT", "mlat_deg"),
        ("SML_change", "sml_change_nt"),
        ("SML_min", "sml_end_nt"),
    ];
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    let column = |name: &str| {
        headers
            .iter()
            .position(|header| header == name)
            .ok_or_else(|| format!("SOPHIE has no column {name}"))
    };
    let (date_at, phase_at, flag_at) = (column("Date")?, column("Phase")?, column("Flag")?);
    let columns = COLUMNS
        .iter()
        .map(|(header, name)| Ok((column(header)?, *name)))
        .collect::<Result<Vec<_>, String>>()?;
    let phases = reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let cell = |at: usize| record.get(at).unwrap_or_default().trim();
            let at = cell(date_at)
                .split_once('-')
                .and_then(|(day, clock)| {
                    Timestamp::parse(&format!("{}T{clock}", day.replace('/', "-")))
                })
                .ok_or_else(|| format!("SOPHIE: bad date in {record:?}"))?;
            let name = NAMES
                .iter()
                .find(|(code, _)| *code == cell(phase_at))
                .ok_or_else(|| format!("SOPHIE: unknown phase in {record:?}"))?
                .1;
            let mut attributes = Map::new();
            phase(&mut attributes, name, cell(flag_at));
            keep(
                &mut attributes,
                columns
                    .iter()
                    .map(|(at, name)| (*name, cell(*at)))
                    .filter(|(_, cell)| !overflowed(cell)),
            );
            Ok((at, attributes))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(in_phases(in_order(phases)))
}

/// A Fortran-style field too narrow for its number: `*******`.
fn overflowed(cell: &str) -> bool {
    !cell.is_empty() && cell.chars().all(|c| c == '*')
}

/// The phases by time, each (time, phase) once: the SOPHIE EPT 80 file repeats two rows of
/// 2022-07-07, which would otherwise run a phase backwards.
fn in_order(
    mut phases: Vec<(Timestamp, Map<String, Value>)>,
) -> Vec<(Timestamp, Map<String, Value>)> {
    phases.sort_by_key(|(at, _)| *at);
    phases
        .dedup_by(|later, earlier| later.0 == earlier.0 && later.1["phase"] == earlier.1["phase"]);
    phases
}

/// SOPHIE-M (Bower et al. 2025): whitespace-separated year, month, day, hour, minute, phase
/// and SMU flag, after a few lines of text. The file's legend says 2 is recovery and 3
/// expansion, but its phases run growth, 2, 3, and 2 lasts as long as SOPHIE's expansions
/// and starts with them: 2 is the expansion.
fn sophie_m(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const NAMES: [&str; 5] = [
        "quiet",
        "growth",
        "expansion",
        "recovery",
        "multiple intensification",
    ];
    let phases = text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|cells| cells.len() == 7 && cells.iter().all(|cell| cell.parse::<u16>().is_ok()))
        .map(|cells| {
            let n: Vec<u16> = cells.iter().filter_map(|cell| cell.parse().ok()).collect();
            let small = |at: usize| u8::try_from(n[at]).ok();
            let at = (|| {
                utc(
                    i32::from(n[0]),
                    small(1)?,
                    small(2)?,
                    small(3)?,
                    small(4)?,
                    0.0,
                )
            })()
            .ok_or_else(|| format!("SOPHIE-M: bad time in {cells:?}"))?;
            let name = NAMES
                .get(usize::from(n[5]))
                .ok_or_else(|| format!("SOPHIE-M: unknown phase in {cells:?}"))?;
            let mut attributes = Map::new();
            phase(&mut attributes, name, cells[6]);
            Ok((at, attributes))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(in_phases(phases))
}

/// Klingenstein et al.'s refined magnetopause crossings: `#` comment lines, then a
/// tab-separated table of number, UTC time, probe (C1, C3, tha to the), direction, group and
/// the spacecraft's radial distance.
fn refined_crossings(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let table: String = text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| format!("{line}\n"))
        .collect();
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(b'\t')
        .from_reader(table.as_bytes());
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let cell = |at: usize| record.get(at).unwrap_or_default().trim();
            let at = Timestamp::parse(cell(1))
                .ok_or_else(|| format!("bad crossing time in {record:?}"))?;
            let probe = match cell(2) {
                "C1" => "Cluster 1".to_owned(),
                "C3" => "Cluster 3".to_owned(),
                code => match code.strip_prefix("th") {
                    Some(letter) if letter.len() == 1 => {
                        format!("THEMIS {}", letter.to_uppercase())
                    }
                    _ => return Err(format!("unknown probe in {record:?}")),
                },
            };
            let direction = match cell(3) {
                "sphere->sheath" => "magnetosphere to magnetosheath",
                "sheath->sphere" => "magnetosheath to magnetosphere",
                _ => return Err(format!("unknown direction in {record:?}")),
            };
            let mut attributes = Map::new();
            attributes.insert("probe".into(), Value::from(probe));
            attributes.insert("direction".into(), Value::from(direction));
            keep(&mut attributes, [("group", cell(4)), ("r_sc_re", cell(5))]);
            Ok(point(
                format!("{}|{}|{}", cell(1), cell(2), cell(3)),
                at,
                attributes,
            ))
        })
        .collect()
}

/// A frozen CSV with a header, its `start` and `stop` columns in RFC 3339 (a stop in year 1 is
/// none: a point), every other column an attribute.
fn timed_csv(text: &str, start: &str, stop: &str) -> Result<Vec<Item>, String> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    let column = |name: &str| headers.iter().position(|header| header == name);
    let (Some(start_at), Some(stop_at)) = (column(start), column(stop)) else {
        return Err(format!("no {start} or {stop} column"));
    };
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let first = record
                .get(start_at)
                .and_then(Timestamp::parse)
                .ok_or_else(|| format!("bad {start} in {record:?}"))?;
            let last = record
                .get(stop_at)
                .filter(|cell| !cell.starts_with("0001-"))
                .and_then(Timestamp::parse)
                .map_or(first, |last| last.max(first));
            let mut attributes = Map::new();
            keep(
                &mut attributes,
                headers
                    .iter()
                    .zip(record.iter())
                    .enumerate()
                    .filter(|(index, _)| *index != start_at && *index != stop_at)
                    .map(|(_, pair)| pair),
            );
            // The files read this way are frozen: the whole row keys its event.
            let id = record.iter().collect::<Vec<_>>().join("|");
            Ok(Item {
                id,
                start: first,
                stop: last,
                attributes,
            })
        })
        .collect()
}

/// The ICME multi-catalogue (e-cienciaDatos): a CSV whose events run from `icme_start` to
/// `mo_end`. Of its 160 columns, the ones that place and source the event are kept.
fn icme_multicatalog(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut items = timed_csv(text, "icme_start", "mo_end")?;
    for item in &mut items {
        let row = std::mem::take(&mut item.attributes);
        let cell = |column: &str| row.get(column).and_then(Value::as_str).unwrap_or_default();
        let number = |column: &str| row.get(column).filter(|value| value.is_number()).cloned();
        // Some ICMEs come from two source catalogues, with slightly different ends: both stay.
        item.id = format!(
            "{}|{}|{}",
            item.start.rfc3339().unwrap_or_default(),
            cell("spacecraft"),
            cell("cat_source")
        );
        let sheath = row.get("flg_sheath").and_then(Value::as_f64);
        let fields = [
            (
                "spacecraft",
                Some(icme_spacecraft(cell("spacecraft")).into()),
            ),
            ("source", Some(icme_source(cell("cat_source")).into())),
            (
                "mo_start",
                Timestamp::parse(cell("mo_start"))
                    .and_then(|at| at.rfc3339().ok())
                    .map(Value::from),
            ),
            ("r_km", number("r_heliodist")),
            ("longitude_hci_deg", number("theta")),
            ("latitude_hci_deg", number("lati")),
            (
                "sheath",
                sheath.map(|flag| (if flag > 0.0 { "yes" } else { "no" }).into()),
            ),
        ];
        item.attributes = fields
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), value?)))
            .collect();
    }
    Ok(items)
}

/// The multi-catalogue spells some spacecraft two ways.
fn icme_spacecraft(name: &str) -> &str {
    match name {
        "SO" | "SolarOrbiter" => "Solar Orbiter",
        "helios" => "Helios",
        "ULYSSES" => "Ulysses",
        other => other,
    }
}

/// The catalogue behind each `cat_N` code, from the multi-catalogue's readme.
fn icme_source(code: &str) -> &str {
    match code {
        "cat_1" => "Möstl et al. (2020), doi:10.3847/1538-4357/abb9a1",
        "cat_2" => "Nieves-Chinchilla et al. (2018), doi:10.1007/s11207-018-1247-z",
        "cat_3" => "STEREO ICME list, https://parker.gsfc.nasa.gov/ICME_catalogs/STEREO/",
        "cat_5" => "Helios ICME list, https://parker.gsfc.nasa.gov/ICME_catalogs/Helios/",
        "cat_6" => "Solar Orbiter ICME list, https://parker.gsfc.nasa.gov/ICME_catalogs/SO/",
        "cat_7" => "Parker Solar Probe ICME list, https://parker.gsfc.nasa.gov/ICME_catalogs/PSP/",
        "cat_8" => "Commission et al. (2014), doi:10.2769/88565",
        "cat_9" => "Regnault et al. (2020), doi:10.1029/2020JA028150",
        "cat_10" => "Richardson & Cane (2010), doi:10.1007/s11207-010-9568-6",
        "cat_11" => "Jian et al. (2018), doi:10.3847/1538-4357/aab189",
        "cat_12" => "Jian et al. (2006), doi:10.1007/s11207-006-0133-2",
        "cat_13" => "Du et al. (2010), doi:10.1007/s11207-009-9505-8",
        other => other,
    }
}

/// A LLAMAICE time, `1995-02-07T18:48` or with seconds; `-` and `None` mark a missing one.
fn llamaice_time(cell: &str) -> Result<Option<Timestamp>, String> {
    let parsed = match cell.trim() {
        "-" | "None" | "" => return Ok(None),
        minutes if minutes.len() == 16 => Timestamp::parse(&format!("{minutes}:00")),
        seconds => Timestamp::parse(seconds),
    };
    parsed.map(Some).ok_or_else(|| format!("bad time {cell:?}"))
}

fn time_value(at: Timestamp) -> Option<Value> {
    at.rfc3339().ok().map(Value::from)
}

/// The two LLAMAICE files, read together: the team's boundaries, then the catalogues'.
const FILE_BREAK: &str = "\n\u{1c}\n";

/// Every LLAMAICE candidate CME, a row of the team's CSV: its number, the CMEs it interacts
/// with, five boundaries in time order (sheath start, start of the sheath/ejecta mixed region,
/// ejecta start and end, end of the trailing mixed region), the high-speed stream catalogues
/// it matches, and a comment saying whether the team believes it is a CME. A candidate the
/// team gave no boundary spans what the catalogues that listed it said.
fn llamaice(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const BOUNDARIES: [&str; 5] = [
        "sheath_start",
        "front_mixed_start",
        "ejecta_start",
        "ejecta_end",
        "back_mixed_end",
    ];
    let (team, catalogues) = text
        .split_once(FILE_BREAK)
        .ok_or("the catalogues' boundaries are missing")?;
    let listed = llamaice_catalogues(catalogues)?;
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(team.as_bytes());
    let mut items = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|error| error.to_string())?;
        let cell = |at: usize| record.get(at).unwrap_or_default();
        let listing: Vec<_> = listed.iter().filter(|row| row.event == cell(0)).collect();
        let mut attributes = Map::new();
        let mut times = Vec::new();
        for (index, name) in BOUNDARIES.iter().enumerate() {
            if let Some(at) = llamaice_time(cell(2 + index))? {
                times.push(at);
                attributes.extend(time_value(at).map(|value| (name.to_string(), value)));
            }
        }
        let bounds_from = if times.is_empty() {
            times.extend(
                listing
                    .iter()
                    .flat_map(|row| [row.item.start, row.item.stop]),
            );
            "catalogues"
        } else {
            "LLAMAICE"
        };
        let (Some(&start), Some(&stop)) = (times.iter().min(), times.iter().max()) else {
            return Err(format!("no time for LLAMAICE CME {}", cell(0)));
        };
        let mut names: Vec<_> = listing.iter().map(|row| row.catalogue).collect();
        names.sort_unstable();
        names.dedup();
        attributes.insert("bounds_from".to_owned(), bounds_from.into());
        attributes.insert("catalogues".to_owned(), names.join(", ").into());
        keep(
            &mut attributes,
            [
                ("llamaice_event", cell(0)),
                ("interacts_with", cell(1)),
                ("hss", cell(7)),
                ("comment", cell(8)),
            ],
        );
        items.push(Item {
            id: cell(0).to_owned(),
            start,
            stop,
            attributes,
        });
    }
    Ok(items)
}

/// One ICME of a catalogue LLAMAICE collates, with the LLAMAICE CME it was matched to.
struct Listed<'a> {
    event: &'a str,
    catalogue: &'a str,
    item: Item,
}

/// The ICMEs of the catalogues LLAMAICE collates, from the file grouping them by LLAMAICE CME:
/// whitespace-separated rows of the LLAMAICE number, its time and day of year, the catalogue,
/// the sheath start, the ejecta start and end, and the time of the CME at the Sun. An ICME
/// LLAMAICE matched to several of its times is repeated: it stays once.
fn llamaice_catalogues(text: &str) -> Result<Vec<Listed<'_>>, String> {
    let mut seen = std::collections::HashSet::new();
    let mut listed = Vec::new();
    for line in text.lines() {
        let cells: Vec<&str> = line.split_whitespace().collect();
        let [event, _, _, catalogue, sheath, front, end, cme] = cells[..] else {
            if cells.is_empty() {
                continue;
            }
            return Err(format!("not 8 cells: {line:?}"));
        };
        if !seen.insert((catalogue, sheath, front, end)) {
            continue;
        }
        let missing = || format!("no ejecta in {line:?}");
        let ejecta_start = llamaice_time(front)?.ok_or_else(missing)?;
        let ejecta_end = llamaice_time(end)?.ok_or_else(missing)?;
        let id = format!("{sheath}|{front}|{end}");
        let sheath = llamaice_time(sheath)?;
        let mut attributes = Map::new();
        keep(&mut attributes, [("llamaice_event", event)]);
        let times = [
            ("sheath_start", sheath),
            ("ejecta_start", Some(ejecta_start)),
            ("ejecta_end", Some(ejecta_end)),
            ("cme_time", llamaice_time(cme)?),
        ];
        for (name, at) in times {
            attributes.extend(
                at.and_then(time_value)
                    .map(|value| (name.to_owned(), value)),
            );
        }
        let start = sheath.unwrap_or(ejecta_start);
        let item = Item {
            id,
            start,
            stop: ejecta_end.max(start),
            attributes,
        };
        listed.push(Listed {
            event,
            catalogue,
            item,
        });
    }
    Ok(listed)
}

/// The ICMEs of one catalogue LLAMAICE collates, `part`.
fn llamaice_source(text: &str, part: &str) -> Result<Vec<Item>, String> {
    Ok(llamaice_catalogues(text)?
        .into_iter()
        .filter(|row| row.catalogue == part)
        .map(|row| row.item)
        .collect())
}

/// The SITL segments: no header, `, ` between 25 cells (the last, the discussion, may hold
/// more), times as `2015-05-06 01:45:25`.
fn sitl_segments(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.splitn(25, ", ").collect();
            let [id, start, stop, _, fom, _, _, status, _, sitl, ..] = cells[..] else {
                return Err(format!("short segment: {line:?}"));
            };
            let time = |text: &str| {
                Timestamp::parse(&format!("{}Z", text.trim().replacen(' ', "T", 1)))
                    .ok_or_else(|| format!("segment {id}: bad time {text:?}"))
            };
            let mut attributes = Map::new();
            let discussion = cells.get(24).copied().unwrap_or("");
            keep(
                &mut attributes,
                [
                    ("fom", fom),
                    ("status", status),
                    ("sitl", sitl),
                    ("discussion", discussion),
                ],
            );
            Ok(Item {
                id: id.trim().to_owned(),
                start: time(start)?,
                stop: time(stop)?,
                attributes,
            })
        })
        .collect()
}

/// LINKCAT's 39 whitespace-separated columns, in the order of its header file, with the
/// units the header file gives; `None` for the columns that are the event's key and ends.
const LINKCAT_COLUMNS: [Option<&str>; 39] = [
    Some("hicat_id"),
    Some("sse_launch_time"),
    Some("target_name"),
    Some("target_arrival_time"),
    None,
    Some("sc_insitu"),
    Some("icme_start_time"),
    Some("arrival_difference_h"),
    Some("sc_heliodistance_au"),
    Some("sc_long_heeq_deg"),
    Some("sc_lat_heeq_deg"),
    Some("source_type"),
    Some("source_long_heeq_deg"),
    Some("source_lat_heeq_deg"),
    Some("flare_class"),
    Some("flare_start_time"),
    Some("flare_end_time"),
    Some("flare_peak_time"),
    Some("cme_sse_long_heeq_deg"),
    Some("cme_sse_lat_heeq_deg"),
    Some("cme_sse_speed_km_s"),
    Some("cme_target_speed_km_s"),
    None,
    None,
    Some("mo_bmean_nt"),
    Some("mo_bstd_nt"),
    Some("mo_bzmean_nt"),
    Some("mo_bzmin_nt"),
    Some("mo_mva_axis_long_deg"),
    Some("mo_mva_axis_lat_deg"),
    Some("mo_mva_ratio"),
    Some("gsr_start_time"),
    Some("gsr_end_time"),
    Some("gsr_axis_long_deg"),
    Some("gsr_axis_lat_deg"),
    Some("gsr_impact_au"),
    Some("vht_x_km_s"),
    Some("vht_y_km_s"),
    Some("vht_z_km_s"),
];
const LINKCAT_ICMECAT_ID: usize = 4;
const LINKCAT_ICME_START: usize = 6;
const LINKCAT_MO_START: usize = 22;
const LINKCAT_MO_END: usize = 23;

/// `2007-05-25T03:35Z`, as HELCATS writes a time.
fn helcats_time(text: &str) -> Option<Timestamp> {
    let minutes = text.strip_suffix('Z')?;
    Timestamp::parse(&format!("{minutes}:00Z"))
}

/// LINKCAT: one row per CME and in situ target; the event is the magnetic obstacle.
fn linkcat(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.split_whitespace().collect();
            if cells.len() != LINKCAT_COLUMNS.len() {
                return Err(format!(
                    "{} columns, not {}: {line:?}",
                    cells.len(),
                    LINKCAT_COLUMNS.len()
                ));
            }
            let id = cells[LINKCAT_ICMECAT_ID];
            // A missing time is written 9999-99-99T99:99Z: without the obstacle's start, the
            // ICME's; without its end, a point.
            let start = helcats_time(cells[LINKCAT_MO_START])
                .or_else(|| helcats_time(cells[LINKCAT_ICME_START]))
                .ok_or_else(|| format!("{id}: no start"))?;
            let stop = helcats_time(cells[LINKCAT_MO_END]).map_or(start, |stop| stop.max(start));
            let mut attributes = Map::new();
            for (name, cell) in LINKCAT_COLUMNS.iter().zip(&cells) {
                let Some(name) = name else { continue };
                let value = match name.ends_with("_time") {
                    true => helcats_time(cell)
                        .and_then(|at| at.rfc3339().ok())
                        .map(Value::from),
                    false => value(cell),
                };
                if let Some(value) = value {
                    attributes.insert((*name).to_owned(), value);
                }
            }
            Ok(Item {
                id: id.to_owned(),
                start,
                stop,
                attributes,
            })
        })
        .collect()
}

/// A column name as an attribute name: `Magnetic Field Upstream (nT)` becomes
/// `magnetic_field_upstream_nt`.
fn slug(name: &str) -> String {
    let spaced: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join("_")
}

/// A time in unix seconds, to the microsecond.
fn unix_seconds(seconds: f64) -> Option<Timestamp> {
    Timestamp::from_unix_nanos((seconds * 1e6).round() as i64 * 1_000)
}

#[derive(Clone, Copy)]
enum SwarmCell {
    Number,
    Band,
    Flag,
    Conjunction,
}

/// The columns of a Swarm-EMIC row after its begin and end, as its Zenodo description names
/// them (the N x 35 layout with the confidence matrix).
const SWARM_EMIC_COLUMNS: [(&str, SwarmCell); 33] = [
    ("duration_s", SwarmCell::Number),
    ("f_ctr_hz", SwarmCell::Number),
    ("f_bw_hz", SwarmCell::Number),
    ("ellipticity", SwarmCell::Number),
    ("p2p_min_nt", SwarmCell::Number),
    ("p2p_median_nt", SwarmCell::Number),
    ("p2p_max_nt", SwarmCell::Number),
    ("b_min_ctr_nt", SwarmCell::Number),
    ("emic_band", SwarmCell::Band),
    ("mlt_begin_h", SwarmCell::Number),
    ("mlt_ctr_h", SwarmCell::Number),
    ("mlt_end_h", SwarmCell::Number),
    ("lm_begin", SwarmCell::Number),
    ("lm_ctr", SwarmCell::Number),
    ("lm_end", SwarmCell::Number),
    ("lstar_begin", SwarmCell::Number),
    ("lstar_ctr", SwarmCell::Number),
    ("lstar_end", SwarmCell::Number),
    ("geo_lat_begin_deg", SwarmCell::Number),
    ("geo_lat_end_deg", SwarmCell::Number),
    ("geo_lon_begin_deg", SwarmCell::Number),
    ("geo_lon_end_deg", SwarmCell::Number),
    ("cgm_lat_begin_deg", SwarmCell::Number),
    ("cgm_lat_end_deg", SwarmCell::Number),
    ("cgm_lon_begin_deg", SwarmCell::Number),
    ("cgm_lon_end_deg", SwarmCell::Number),
    ("pc1_compressional", SwarmCell::Flag),
    ("pc1_transverse", SwarmCell::Flag),
    ("pc1_matched", SwarmCell::Flag),
    ("alfven_wave", SwarmCell::Flag),
    ("carisma_conjugate", SwarmCell::Flag),
    ("vap_a", SwarmCell::Conjunction),
    ("vap_b", SwarmCell::Conjunction),
];

/// A Swarm-EMIC file: one wave per line, no header.
fn swarm_emic(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(swarm_emic_wave)
        .collect()
}

/// The begin is a MATLAB datenum kept to 4 decimals (8.64 s), so the event lasts its
/// `duration`, which the file gives to the millisecond, rather than running to the as
/// coarsely rounded end.
fn swarm_emic_wave(line: &str) -> Result<Item, String> {
    let cells: Vec<&str> = line.split(',').map(str::trim).collect();
    if cells.len() != SWARM_EMIC_COLUMNS.len() + 2 {
        return Err(format!(
            "a Swarm-EMIC row has {} columns, not 35: {line}",
            cells.len()
        ));
    }
    let begin: f64 = number(cells[0], "Swarm-EMIC begin")?;
    let duration: f64 = number(cells[2], "Swarm-EMIC duration")?;
    let start_millis = ((begin - MATLAB_UNIX_EPOCH_DAY) * 86_400_000.0).round() as i64;
    let start = Timestamp::from_unix_millis(start_millis);
    let stop = Timestamp::from_unix_millis(start_millis + (duration * 1000.0).round() as i64);
    let (Some(start), Some(stop)) = (start, stop) else {
        return Err(format!("bad Swarm-EMIC times: {line}"));
    };
    let mut attributes = Map::new();
    for ((name, kind), cell) in SWARM_EMIC_COLUMNS.iter().zip(&cells[2..]) {
        let number: f64 = number(cell, name)?;
        if let Some(value) = swarm_emic_value(*kind, number) {
            attributes.insert((*name).to_owned(), value?);
        }
    }
    Ok(Item {
        id: format!("{}|{}|{}", cells[0], cells[1], cells[3]),
        start,
        stop,
        attributes,
    })
}

/// MATLAB's datenum of 1970-01-01.
const MATLAB_UNIX_EPOCH_DAY: f64 = 719_529.0;

/// Nothing for a NaN; an error for a code the description does not define.
fn swarm_emic_value(kind: SwarmCell, number: f64) -> Option<Result<Value, String>> {
    if number.is_nan() {
        return None;
    }
    let code = number as i64;
    let undefined = || Err(format!("undefined Swarm-EMIC code {number}"));
    if !matches!(kind, SwarmCell::Number) && number.fract() != 0.0 {
        return Some(undefined());
    }
    Some(match kind {
        SwarmCell::Number => Ok(Value::from(number)),
        SwarmCell::Band => match code {
            -1 => Ok(Value::from("unknown")),
            0 => Ok(Value::from("above H+")),
            1 => Ok(Value::from("below H+")),
            2 => Ok(Value::from("below He+")),
            3 => Ok(Value::from("below O+")),
            _ => undefined(),
        },
        SwarmCell::Flag => match code {
            0 | 1 => Ok(Value::Bool(code == 1)),
            _ => undefined(),
        },
        SwarmCell::Conjunction => match code {
            0..=3 => Ok(Value::from(code)),
            _ => undefined(),
        },
    })
}

/// The SHARP database of shocks: `#` comment lines, the last of them naming the columns,
/// then one shock per line; `part` is the spacecraft. The time is in unix seconds, an MMS
/// burst interval also when there is one, and `-1e30` fills a value missing.
fn sharp_shocks(text: &str, part: &str) -> Result<Vec<Item>, String> {
    const FILL: f64 = -1e29;
    let names: Vec<String> = text
        .lines()
        .filter_map(|line| line.strip_prefix("#Spacecraft,"))
        .map(|rest| rest.split(',').map(|name| name.trim().to_owned()).collect())
        .next()
        .ok_or("no column line (#Spacecraft,…)")?;
    let column = |name: &str| names.iter().position(|known| known == name);
    let time = column("time").ok_or("no time column")?;
    text.lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| line.split(',').map(str::trim).collect::<Vec<_>>())
        .filter(|cells| cells.first() == Some(&part))
        .map(|cells| {
            let values = &cells[1..];
            let seconds = |at: usize| values.get(at).and_then(|cell| cell.parse::<f64>().ok());
            let at = seconds(time)
                .and_then(unix_seconds)
                .ok_or_else(|| format!("bad time in {cells:?}"))?;
            let mut attributes = Map::new();
            for (index, name) in names.iter().enumerate() {
                let Some(cell) = values.get(index) else {
                    continue;
                };
                match name.as_str() {
                    "time" => {}
                    "direction" => {
                        let direction = match *cell {
                            "1" => "in",
                            "-1" => "out",
                            other => other,
                        };
                        attributes.insert("direction".to_owned(), Value::from(direction));
                    }
                    "burst_start" | "burst_end" => {
                        let burst = seconds(index)
                            .filter(|seconds| *seconds > 0.0)
                            .and_then(unix_seconds);
                        if let Some(burst) = burst.and_then(|at| at.rfc3339().ok()) {
                            attributes.insert(format!("{name}_time"), Value::from(burst));
                        }
                    }
                    _ if cell.parse::<f64>().is_ok_and(|value| value <= FILL) => {}
                    _ => keep(&mut attributes, [(name.to_lowercase().as_str(), *cell)]),
                }
            }
            Ok(point(values[time].to_owned(), at, attributes))
        })
        .collect()
}

/// The IPShocks database (Helsinki): a CSV whose first six columns are the shock's year,
/// month, day, hour, minute and second, the others its parameters, named with their units.
fn ipshocks(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let names: Vec<String> = reader
        .headers()
        .map_err(|error| error.to_string())?
        .iter()
        .map(slug)
        .collect();
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let part = |at: usize| record.get(at).unwrap_or("");
            let at = utc(
                number(part(0), "year")?,
                number(part(1), "month")?,
                number(part(2), "day")?,
                number(part(3), "hour")?,
                number(part(4), "minute")?,
                number(part(5), "second")?,
            )
            .ok_or_else(|| format!("bad time in {record:?}"))?;
            let mut attributes = Map::new();
            keep(
                &mut attributes,
                names.iter().map(String::as_str).zip(record.iter()).skip(6),
            );
            let id = format!("{}/{}", part(6), at.rfc3339().unwrap_or_default());
            Ok(point(id, at, attributes))
        })
        .collect()
}

/// A list in the HPEvent format (CDAWeb's event lists, the STEREO Science Center's), read
/// by cocat's own HPEvent reader. Attributes take the field's name in lower case and its
/// unit; comments write `_` for spaces; STEREO's 1 and -1 are A and B. `part`, when given,
/// names the fields, for a list whose header miscounts them.
fn hpevent(text: &str, part: &str) -> Result<Vec<Item>, String> {
    let names: Vec<&str> = part.split_whitespace().collect();
    let names = (!names.is_empty()).then_some(names.as_slice());
    let list = cocat_core::hpevent::read(text, names).map_err(|error| error.to_string())?;
    let renamed: HashMap<&str, String> = list
        .fields
        .iter()
        .map(|field| {
            let name = field.name.to_lowercase();
            let name = match &field.unit {
                Some(unit) => format!("{name}_{}", slug(unit)),
                None => name,
            };
            (field.name.as_str(), name)
        })
        .collect();
    let first_field = list.fields.first().map(|field| field.name.clone());
    Ok(list
        .events
        .into_iter()
        .map(|event| {
            let label = first_field
                .as_ref()
                .and_then(|name| event.attributes.get(name))
                .map(|value| value.to_string())
                .unwrap_or_default();
            let id = format!("{}|{}|{label}", event.start, event.stop);
            let attributes = event
                .attributes
                .into_iter()
                .map(|(name, value)| {
                    let renamed = renamed
                        .get(name.as_str())
                        .cloned()
                        .unwrap_or_else(|| name.to_lowercase());
                    let value = match (renamed.as_str(), value) {
                        ("stereo", Value::Number(side)) => match side.as_i64() {
                            Some(1) => Value::from("A"),
                            Some(-1) => Value::from("B"),
                            _ => Value::Number(side),
                        },
                        (name, Value::String(text)) if name.contains("comment") => {
                            Value::from(text.replace('_', " "))
                        }
                        (_, value) => value,
                    };
                    (renamed, value)
                })
                .collect();
            Item {
                id,
                start: event.start,
                stop: event.stop,
                attributes,
            }
        })
        .collect())
}

/// The sightings of the Carrington event's aurora (1859), a CSV with its times in UTC.
fn aurora_sightings(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    timed_csv(text, "start_time_utc", "stop_time_utc")
}

/// HIGeoCAT, as JSON: `columns` naming each cell of the `data` rows, units in brackets.
/// The event is the CME's first sighting in HI1; its back-projected launches (one per fit:
/// FP, SSE, HM) are times among its attributes.
fn higeocat(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let table: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let columns: Vec<&str> = table["columns"]
        .as_array()
        .ok_or("no columns")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let names: Vec<String> = columns
        .iter()
        .map(|column| slug(&column.replace("[kms-1]", "km_s").replace("[UTC]", "time")))
        .collect();
    let column = |name: &str| columns.iter().position(|known| *known == name);
    let (Some(id), Some(date)) = (column("ID"), column("Date [UTC]")) else {
        return Err("no ID or Date [UTC] column".to_owned());
    };
    let time = |text: &str| Timestamp::parse(&format!("{}:00Z", text.trim().replacen(' ', "T", 1)));
    table["data"]
        .as_array()
        .ok_or("no data")?
        .iter()
        .map(|row| {
            let cells: Vec<&str> = row
                .as_array()
                .ok_or("a row is not a list")?
                .iter()
                .map(|cell| cell.as_str().unwrap_or(""))
                .collect();
            let key = cells.get(id).copied().unwrap_or_default();
            let at = cells
                .get(date)
                .and_then(|cell| time(cell))
                .ok_or_else(|| format!("{key}: bad date"))?;
            let mut attributes = Map::new();
            for (index, (name, cell)) in names.iter().zip(&cells).enumerate() {
                if index == id || index == date {
                    continue;
                }
                match name.ends_with("_time") {
                    true => {
                        if let Some(launch) = time(cell).and_then(|at| at.rfc3339().ok()) {
                            attributes.insert(name.clone(), Value::from(launch));
                        }
                    }
                    false => keep(&mut attributes, [(name.as_str(), *cell)]),
                }
            }
            Ok(point(key.to_owned(), at, attributes))
        })
        .collect()
}

/// Whether link `href` fits `pattern`: `#` is a digit, `*` any run of characters, the
/// rest itself. `wi_####.html` finds the CfA's yearly Wind pages.
fn linked(pattern: &str, href: &str) -> bool {
    match (pattern.chars().next(), href.chars().next()) {
        (None, None) => true,
        (Some('*'), _) => {
            linked(&pattern[1..], href)
                || href
                    .chars()
                    .next()
                    .is_some_and(|c| linked(pattern, &href[c.len_utf8()..]))
        }
        (Some('#'), Some(c)) if c.is_ascii_digit() => linked(&pattern[1..], &href[1..]),
        (Some(p), Some(c)) if p == c && p != '#' => {
            linked(&pattern[p.len_utf8()..], &href[c.len_utf8()..])
        }
        _ => false,
    }
}

/// The text of each row's cells, from an HTML page's tables.
fn table_rows(html: &str) -> Vec<Vec<String>> {
    let page = scraper::Html::parse_document(html);
    let rows = scraper::Selector::parse("tr").expect("a valid selector");
    let cells = scraper::Selector::parse("td, th").expect("a valid selector");
    page.select(&rows)
        .map(|row| {
            row.select(&cells)
                .map(|cell| {
                    cell.text()
                        .collect::<String>()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect()
        })
        .collect()
}

/// A table of the SIDC's VO-TAP service, asked as CSV: `granule_uid` keys each row, and a
/// column whose name ends in `_time` holds a Julian day. `part` names the start and stop
/// columns; a stop that is missing or before the start makes the event an instant.
fn sidc_table(text: &str, part: &str) -> Result<Vec<Item>, String> {
    let (start, stop) = part.split_once(' ').ok_or("part: start and stop columns")?;
    let mut reader = csv::ReaderBuilder::new().from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let cell = |name: &str| {
                headers
                    .iter()
                    .position(|header| header == name)
                    .and_then(|at| record.get(at))
            };
            let first = cell(start)
                .and_then(julian_day)
                .ok_or_else(|| format!("bad {start} in {record:?}"))?;
            let last = cell(stop)
                .and_then(julian_day)
                .map_or(first, |last| last.max(first));
            let cells: Vec<(&str, String)> = headers
                .iter()
                .zip(record.iter())
                .filter(|(header, _)| !["granule_uid", start, stop].contains(header))
                .map(|(header, cell)| match header.ends_with("_time") {
                    true => (
                        header,
                        julian_day(cell)
                            .and_then(|at| at.rfc3339().ok())
                            .unwrap_or_default(),
                    ),
                    false => (header, cell.to_owned()),
                })
                .collect();
            let mut attributes = Map::new();
            keep(
                &mut attributes,
                cells.iter().map(|(name, cell)| (*name, cell.as_str())),
            );
            Ok(Item {
                id: cell("granule_uid").ok_or("no granule_uid")?.to_owned(),
                start: first,
                stop: last,
                attributes,
            })
        })
        .collect()
}

/// A Julian day, to the second: the SIDC's times are given to the minute.
fn julian_day(cell: &str) -> Option<Timestamp> {
    let day: f64 = cell.trim().parse().ok()?;
    let seconds = ((day - 2_440_587.5) * 86_400.0).round();
    Timestamp::from_unix_nanos(seconds as i64 * 1_000_000_000)
}

/// NOAA's solar proton events affecting the Earth environment: one HTML table, ten cells per
/// event (begin, maximum, >10 MeV peak in pfu, region, location, flare, type II, type IV, CME
/// speed, notes). A row of the page can hold two events, a `<tr>` being missing.
fn noaa_proton_events(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const NAMES: [&str; 8] = [
        "peak_flux_pfu",
        "region",
        "location",
        "flare",
        "type_ii",
        "type_iv",
        "cme_speed_km_s",
        "notes",
    ];
    table_rows(text)
        .iter()
        .flat_map(|row| row.chunks(10))
        .filter(|cells| cells.len() == 10 && noaa_time(&cells[0]).is_some())
        .map(|cells| {
            let start = noaa_time(&cells[0]).ok_or("no begin")?;
            let peak = noaa_time(&cells[1]).ok_or_else(|| format!("bad maximum in {cells:?}"))?;
            let flux = cells[2].replace(',', "");
            let notes = cells[9].replace("Flux Plot", "").replace("a>", "");
            let values = [
                &flux, &cells[3], &cells[4], &cells[5], &cells[6], &cells[7], &cells[8], &notes,
            ];
            let mut attributes = Map::new();
            keep(
                &mut attributes,
                NAMES
                    .into_iter()
                    .zip(values.map(|cell| cell.trim()))
                    .filter(|(_, cell)| *cell != "N/A"),
            );
            Ok(Item {
                // Two events begin on 2014-01-06 at 09:15: the maximum tells them apart.
                id: format!("{}/{}", cells[0], cells[1]),
                start,
                stop: peak.max(start),
                attributes,
            })
        })
        .collect()
}

/// NOAA's `1976 04/30 2120`: year, month/day, hour and minute. One cell writes the last
/// space as a slash (`1979 07/07/1010`).
fn noaa_time(cell: &str) -> Option<Timestamp> {
    let parts: Vec<&str> = cell
        .split([' ', '/'])
        .filter(|part| !part.is_empty())
        .collect();
    let [year, month, day, clock] = parts[..] else {
        return None;
    };
    let (hour, minute) = (
        clock.get(..2)?.parse().ok()?,
        clock.get(2..4)?.parse().ok()?,
    );
    utc(
        year.parse().ok()?,
        month.parse().ok()?,
        day.parse().ok()?,
        hour,
        minute,
        0.0,
    )
}

/// A day of the year with its fraction, as the CfA writes a shock's time.
fn fractional_day(year: i32, day: f64) -> Option<Timestamp> {
    let midnight = utc_doy(year, 1, 0, 0, 0.0)?;
    let nanos = midnight.unix_nanos()? + ((day - 1.0) * 86_400e6).round() as i64 * 1_000;
    Timestamp::from_unix_nanos(nanos)
}

/// A yearly page of the CfA shock database: rows of Year, Month, Day, DOY (with its
/// fraction), UT, X, Y, Z (GSE, Earth radii), Type, a link to the shock's page and when it
/// was updated. `part` is the page's directory, for the link.
fn cfa_shocks(text: &str, part: &str) -> Result<Vec<Item>, String> {
    let page = scraper::Html::parse_document(text);
    let rows = scraper::Selector::parse("tr").expect("a valid selector");
    let cells = scraper::Selector::parse("td").expect("a valid selector");
    let links = scraper::Selector::parse("a").expect("a valid selector");
    page.select(&rows)
        .map(|row| row.select(&cells).collect::<Vec<_>>())
        .filter(|row| row.len() == 11)
        .filter(|row| {
            let year = row[0].text().collect::<String>();
            year.trim().len() == 4 && year.trim().parse::<i32>().is_ok()
        })
        .map(|row| {
            let cell = |at: usize| row[at].text().collect::<String>().trim().to_owned();
            let at = fractional_day(number(&cell(0), "year")?, number(&cell(3), "day")?)
                .ok_or_else(|| format!("bad day {}", cell(3)))?;
            let mut attributes = Map::new();
            let position = [cell(5), cell(6), cell(7)];
            keep(
                &mut attributes,
                [
                    ("x_gse_re", position[0].as_str()),
                    ("y_gse_re", position[1].as_str()),
                    ("z_gse_re", position[2].as_str()),
                    ("type", cell(8).as_str()),
                ],
            );
            let page = row[9]
                .select(&links)
                .next()
                .and_then(|link| link.value().attr("href"));
            if let Some(page) = page {
                let page = format!("{part}{}", page.trim().trim_start_matches("./"));
                attributes.insert("page".to_owned(), Value::from(page));
            }
            let id = format!("{}-{}", cell(0), cell(3));
            Ok(point(id, at, attributes))
        })
        .collect()
}

/// The SODA shock list (NASA GSFC): a JSON array of the shocks the algorithm found at Parker
/// Solar Probe, Solar Orbiter and STEREO-A; `part` picks a spacecraft by its code (PSP, SLO,
/// STA). Its numbers are strings, a blank one is none.
fn soda_shocks(text: &str, part: &str) -> Result<Vec<Item>, String> {
    const KEPT: [(&str, &str); 14] = [
        ("Type", "type"),
        ("Quality", "quality"),
        ("RHS", "rhs"),
        ("B_comp", "b_compression"),
        ("n_comp", "density_compression"),
        ("delta_v", "delta_v_km_s"),
        ("beta_up", "beta_upstream"),
        ("theta_bn", "theta_bn_deg"),
        // `machx` is never below `mmsx` at a fast shock: it is the Alfvén Mach number.
        ("machx", "mach_alfven"),
        ("mmsx", "mach_magnetosonic"),
        ("distance", "distance_rs"),
        ("latitude", "latitude_heeq_deg"),
        ("longitude", "longitude_heeq_deg"),
        ("driver", "driver"),
    ];
    let shocks: Vec<Map<String, Value>> =
        serde_json::from_str(text).map_err(|error| error.to_string())?;
    shocks
        .iter()
        .filter(|shock| shock.get("SC").and_then(Value::as_str) == Some(part))
        .map(|shock| {
            let cell = |field: &str| match shock.get(field) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Number(number)) => number.to_string(),
                _ => String::new(),
            };
            let id = cell("ID");
            let at = slash_time(&cell("Time")).ok_or_else(|| format!("bad time in {id}"))?;
            let cells: Vec<(&str, String)> = KEPT
                .iter()
                .map(|(field, name)| (*name, cell(field)))
                .collect();
            let mut attributes = Map::new();
            keep(
                &mut attributes,
                cells
                    .iter()
                    .map(|(name, cell)| (*name, cell.trim().trim_end_matches('*'))),
            );
            // The page: a starred Mach number was computed with a separate tool, for a shock
            // without the flow's direction.
            if cell("machx").trim().ends_with('*') {
                attributes.insert("mach_alfven_estimated".to_owned(), Value::from(true));
            }
            Ok(point(id, at, attributes))
        })
        .collect()
}

/// A LASSOS ICME catalogue (NASA GSFC) as pandas writes a table to JSON: `{schema, data}`, a
/// row per ICME. An ICME runs from its start (its shock, when it has one) to its end. A speed
/// of 0 is none: the spacecraft measured no plasma.
fn lassos_icmes(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    const KEPT: [(&str, &str); 9] = [
        ("SC", "spacecraft"),
        ("MOclass", "mo_class"),
        ("meanB", "mo_mean_b_nt"),
        ("meanVsw", "mo_mean_speed_km_s"),
        ("Vexp", "mo_expansion_speed_km_s"),
        ("DiP", "distortion_parameter"),
        ("Rau", "distance_au"),
        ("R_au", "distance_au"),
        ("shock", "shock"),
    ];
    let table: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let rows = table["data"].as_array().ok_or("no data")?;
    rows.iter()
        .map(|row| {
            let time = |field: &str| row[field].as_str().and_then(Timestamp::parse);
            let (Some(start), Some(stop)) = (time("ICME_datestart"), time("ICME_dateend")) else {
                return Err(format!("bad times in {row}"));
            };
            // Some catalogues name several ICMEs "-": the start, on its spacecraft, keys one.
            let begun = row["ICME_datestart"].as_str().unwrap_or_default();
            let id = match row["SC"].as_str() {
                Some(spacecraft) => format!("{spacecraft} {begun}"),
                None => begun.to_owned(),
            };
            let mut attributes = Map::new();
            if let Some(mo) = time("MO_datestart").and_then(|at| at.rfc3339().ok()) {
                attributes.insert("mo_start".to_owned(), Value::from(mo));
            }
            for (field, name) in KEPT {
                let speed = matches!(field, "meanVsw" | "Vexp");
                let none = row[field].is_null() || speed && row[field].as_f64() == Some(0.0);
                if !none {
                    attributes.insert(name.to_owned(), row[field].clone());
                }
            }
            Ok(Item {
                id,
                start,
                stop: stop.max(start),
                attributes,
            })
        })
        .collect()
}

/// A flux rope page's time, `1996/01/01 02:01` or with seconds.
fn slash_time(text: &str) -> Option<Timestamp> {
    let iso = text.trim().replace('/', "-").replacen(' ', "T", 1);
    let iso = match iso.len() {
        16 => format!("{iso}:00Z"),
        _ => format!("{iso}Z"),
    };
    Timestamp::parse(&iso)
}

/// What a fluxrope.info column holds, by its header: the attributes it fills, in order.
fn flux_rope_names(header: &str) -> Vec<String> {
    let names: &[&str] = match header {
        "Duration" => &["duration_min"],
        "Duration (s)" => &["duration_s"],
        "Residue" => &["residue"],
        "Rfit, Rdiff" => &["r_fit", "r_diff"],
        "<B> (nT)" => &["b_mean_nt"],
        "Bmax (nT)" => &["b_max_nt"],
        "<β>, <βp>" => &["beta", "beta_p"],
        "<βp>" => &["beta_p"],
        "<Vsw> (km/s)" => &["vsw_km_s"],
        "<Tp> (106K)" => &["tp_mk"],
        "Orientation" => &["theta_deg", "phi_deg"],
        "r (AU)" => &["r_au"],
        other => return vec![slug(other)],
    };
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// A yearly page of the small-scale flux rope database (Hu et al.): one table, a header
/// row, then one rope per row: its number, `start ~ end`, and its parameters. A cell can
/// hold two values (`nan, 1.01`, `θ=60, φ=340`), one per name.
fn flux_ropes(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let rows = table_rows(text);
    let Some(header) = rows
        .iter()
        .position(|row| row.iter().any(|cell| cell == "Time Range"))
    else {
        return Err("no Time Range column".to_owned());
    };
    let headers = &rows[header];
    let range = headers
        .iter()
        .position(|cell| cell == "Time Range")
        .unwrap_or(1);
    rows[header + 1..]
        .iter()
        .filter(|row| row.len() == headers.len())
        .map(|row| {
            let (first, last) = row[range]
                .split_once('~')
                .ok_or_else(|| format!("no range in {row:?}"))?;
            let (start, stop) = (slash_time(first), slash_time(last));
            let (Some(start), Some(stop)) = (start, stop) else {
                return Err(format!("bad range {:?}", row[range]));
            };
            let mut attributes = Map::new();
            for (header, cell) in headers.iter().zip(row) {
                if header == "No." || header == "Time Range" {
                    continue;
                }
                let names = flux_rope_names(header);
                let values: Vec<&str> = match names.len() {
                    1 => vec![cell.as_str()],
                    _ => cell
                        .split(',')
                        .map(|part| part.rsplit('=').next().unwrap_or(part).trim())
                        .collect(),
                };
                keep(
                    &mut attributes,
                    names.iter().map(String::as_str).zip(values),
                );
            }
            Ok(Item {
                id: row[range].clone(),
                start,
                stop: stop.max(start),
                attributes,
            })
        })
        .collect()
}

/// Whether a cell is one of the CDAWeb tables' fill values, a run of 9s: `999.9`, `9999999.`.
fn nines(cell: &str) -> bool {
    let digits: String = cell.chars().filter(|c| *c != '.').collect();
    !digits.is_empty() && digits.chars().all(|c| c == '9')
}

fn keep_unless_nines<'a>(
    attributes: &mut Map<String, Value>,
    cells: impl IntoIterator<Item = (&'a str, &'a str)>,
) {
    keep(
        attributes,
        cells.into_iter().filter(|(_, cell)| !nines(cell.trim())),
    );
}

const CROSSING_SPACECRAFT: [(&str, &str); 21] = [
    ("I8", "IMP 8"),
    ("GE", "Geotail"),
    ("M4", "Magion 4"),
    ("CL", "Cluster"),
    ("A1", "AMPTE CCE"),
    ("A2", "AMPTE IRM"),
    ("E3", "Explorer 33"),
    ("HW", "Hawkeye"),
    ("H2", "HEOS 2"),
    ("I1", "IMP 1"),
    ("I2", "IMP 2"),
    ("I3", "IMP 3"),
    ("I4", "IMP 4"),
    ("I6", "IMP 6"),
    ("IS", "ISEE"),
    ("O5", "OGO 5"),
    ("P7", "Prognoz 7"),
    ("P8", "Prognoz 8"),
    ("P1", "Prognoz 10"),
    ("I7", "IMP 7"),
    ("E2", "Explorer 2"),
];

fn spacecraft(code: &str) -> String {
    CROSSING_SPACECRAFT
        .iter()
        .find(|(known, _)| *known == code)
        .map_or_else(|| code.to_owned(), |(_, name)| (*name).to_owned())
}

/// The bow shock records' 43 fixed-width fields (readme of CDAWeb's bowshock_crossings):
/// width and attribute name; `""` for the time fields read apart.
const BOW_SHOCK_FIELDS: [(usize, &str); 43] = [
    (2, ""),
    (5, ""),
    (4, ""),
    (3, ""),
    (3, ""),
    (3, ""),
    (6, "x_gse_re"),
    (6, "y_gse_re"),
    (6, "z_gse_re"),
    (6, "y_gsm_re"),
    (6, "z_gsm_re"),
    (6, "bx_gse_nt"),
    (6, "by_gse_nt"),
    (6, "bz_gse_nt"),
    (6, "by_gsm_nt"),
    (6, "bz_gsm_nt"),
    (7, "minus_vx_gse_km_s"),
    (7, "minus_vy_gse_km_s"),
    (7, "minus_vz_gse_km_s"),
    (6, "n_up_cm3"),
    (6, "n_down_cm3"),
    (8, "t_up_k"),
    (5, "time_span_min"),
    (6, "b_nt"),
    (7, "flow_speed_km_s"),
    (7, "sound_speed_km_s"),
    (7, "alfven_speed_km_s"),
    (7, "magnetosonic_speed_km_s"),
    (5, "mach_sonic"),
    (6, "mach_alfven"),
    (5, "mach_magnetosonic"),
    (8, "beta"),
    (6, "flow_pressure_npa"),
    (4, "shock_strength"),
    (4, "imf_cone_deg"),
    (4, "imf_clock_deg"),
    (4, "orbit"),
    (2, "leg"),
    (3, "sequence"),
    (2, ""),
    (2, "flag_observation"),
    (2, "flag_shock"),
    (2, "flag_upstream"),
];
const BOW_SHOCK_TRANSITION: usize = 39;

/// A record whose year has two digits or whose day is 0: the Geotail table of 1996 holds
/// one (`GE   96   0 16 11`). Skipped, rather than losing the whole list over it; a record
/// that does not read at all still fails the list, as a changed layout would.
fn impossible_date(line: &str) -> bool {
    let field = |range: std::ops::Range<usize>| {
        line.get(range)
            .map(str::trim)
            .and_then(|cell| cell.parse::<i32>().ok())
    };
    field(2..7).is_some_and(|year| year < 1900) || field(7..11) == Some(0)
}

/// CDAWeb's yearly bow shock tables (IMP 8, Geotail, Magion 4, Cluster): fixed-width
/// records, the shock's time then its position and the upstream solar wind; IMP 8 adds the
/// downstream density, the crossing's direction and quality flags. Seconds of 99 are none.
fn bow_shocks(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty() && !impossible_date(line))
        .map(|line| {
            let mut cells = Vec::with_capacity(BOW_SHOCK_FIELDS.len());
            let mut at = 0;
            for (width, _) in BOW_SHOCK_FIELDS {
                cells.push(line.get(at..at + width).unwrap_or("").trim());
                at += width;
            }
            let second = match cells[5] {
                "99" | "" => 0.0,
                second => number(second, "second")?,
            };
            let start = utc_doy(
                number(cells[1], "year")?,
                number(cells[2], "day")?,
                number(cells[3], "hour")?,
                number(cells[4], "minute")?,
                second,
            )
            .ok_or_else(|| format!("bad time in {line:?}"))?;
            let mut attributes = Map::new();
            attributes.insert("spacecraft".to_owned(), Value::from(spacecraft(cells[0])));
            keep_unless_nines(
                &mut attributes,
                BOW_SHOCK_FIELDS
                    .iter()
                    .zip(&cells)
                    .filter(|((_, name), _)| !name.is_empty())
                    .map(|((_, name), cell)| (*name, *cell)),
            );
            let transition = match cells[BOW_SHOCK_TRANSITION] {
                "0" => Some("into solar wind"),
                "1" => Some("into magnetosheath"),
                "2" => Some("unresolved"),
                _ => None,
            };
            if let Some(transition) = transition {
                attributes.insert("transition".to_owned(), Value::from(transition));
            }
            let id = format!(
                "{}-{}-{}-{}{}{}",
                cells[0], cells[1], cells[2], cells[3], cells[4], cells[5]
            );
            Ok(point(id, start, attributes))
        })
        .collect()
}

/// The magnetopause records' 39 whitespace-separated fields (readme of CDAWeb's
/// magnetopause_crossings); `""` for the time fields read apart.
const MAGNETOPAUSE_FIELDS: [&str; 39] = [
    "",
    "",
    "",
    "",
    "",
    "x_gse_re",
    "y_gse_re",
    "z_gse_re",
    "y_gsm_re",
    "z_gsm_re",
    "b_avg_nt",
    "b_nt",
    "bx_gse_nt",
    "by_gse_nt",
    "bz_gse_nt",
    "by_gsm_nt",
    "bz_gsm_nt",
    "flow_speed_km_s",
    "minus_vx_gse_km_s",
    "minus_vy_gse_km_s",
    "minus_vz_gse_km_s",
    "t_k",
    "n_cm3",
    "flow_pressure_npa",
    "ey_mv_m",
    "beta",
    "alfven_speed_km_s",
    "sound_speed_km_s",
    "magnetosonic_speed_km_s",
    "mach_alfven",
    "mach_sonic",
    "mach_magnetosonic",
    "imf_cone_deg",
    "imf_clock_deg",
    "kp_x10",
    "sunspot_number",
    "dst_nt",
    "ae_nt",
    "source_code",
];

/// CDAWeb's yearly magnetopause tables, 1963-1994: the crossing's time and position, then
/// the solar wind of its hour from OMNI and the geomagnetic indices.
fn omni_magnetopause(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.split_whitespace().collect();
            if cells.len() != MAGNETOPAUSE_FIELDS.len() {
                return Err(format!(
                    "{} fields, not {}: {line:?}",
                    cells.len(),
                    MAGNETOPAUSE_FIELDS.len()
                ));
            }
            let start = utc_doy(
                number(cells[1], "year")?,
                number(cells[2], "day")?,
                number(cells[3], "hour")?,
                number(cells[4], "minute")?,
                0.0,
            )
            .ok_or_else(|| format!("bad time in {line:?}"))?;
            let mut attributes = Map::new();
            attributes.insert("spacecraft".to_owned(), Value::from(spacecraft(cells[0])));
            keep_unless_nines(
                &mut attributes,
                MAGNETOPAUSE_FIELDS
                    .iter()
                    .zip(&cells)
                    .filter(|(name, _)| !name.is_empty())
                    .map(|(name, cell)| (*name, *cell)),
            );
            let id = format!(
                "{}-{}-{}-{}{}",
                cells[0], cells[1], cells[2], cells[3], cells[4]
            );
            Ok(point(id, start, attributes))
        })
        .collect()
}

/// A column of NOAA's SID reports: the attribute it fills, where it sits, and how it reads;
/// `None` is a cell that does not fit the format.
struct SidColumn {
    name: &'static str,
    at: std::ops::Range<usize>,
    read: fn(&str) -> Option<Value>,
}

const fn sid_column(
    name: &'static str,
    at: std::ops::Range<usize>,
    read: fn(&str) -> Option<Value>,
) -> SidColumn {
    SidColumn { name, at, read }
}

/// The columns of each kind of disturbance, from NCEI's format description
/// (https://www.ngdc.noaa.gov/stp/space-weather/ionospheric-data/sids/reports/documentation/format_sudden-ionospheric-disturbances_reports.pdf).
const SID_KINDS: [(&str, &[SidColumn]); 6] = [
    (
        "swf",
        &[
            sid_column("dropout", 28..30, sid_dropout),
            sid_column("importance", 30..32, sid_importance),
        ],
    ),
    (
        "scna",
        &[
            sid_column("absorption_percent", 32..35, sid_percent),
            sid_column("importance", 35..37, sid_importance),
        ],
    ),
    ("sea", &[sid_column("importance", 37..39, sid_importance)]),
    ("spa", &[sid_column("phase_shift_deg", 39..43, sid_signed)]),
    ("ses", &[sid_column("importance", 43..46, sid_importance)]),
    (
        "sfd",
        &[sid_column("frequency_shift_hz", 46..49, sid_tenths)],
    ),
];

/// The columns every report has besides its kind's.
const SID_COMMON: [SidColumn; 5] = [
    sid_column("definiteness", 49..51, sid_definiteness),
    sid_column("transmitter", 51..55, sid_transmitter),
    sid_column("notes", 55..69, sid_blank),
    sid_column("station", 69..74, sid_station),
    sid_column("notes", 74..80, sid_blank),
];

/// The two-digit years of the reports start in 1958.
const SID_FIRST_YEAR: i32 = 58;

/// NOAA's Sudden Ionospheric Disturbance reports of the kind `part`, every yearly file read
/// together: one fixed-width line per station and event. A line repeated word for word is
/// one report; a line whose columns are shifted keeps its text as `report`, with the cells
/// that still read.
fn sid_reports(text: &str, part: &str) -> Result<Vec<Item>, String> {
    let columns = SID_KINDS
        .iter()
        .find(|(kind, _)| *kind == part)
        .map(|(_, columns)| *columns)
        .ok_or_else(|| format!("no SID kind {part:?}"))?;
    let mut seen = std::collections::HashSet::new();
    let mut taken: HashMap<String, usize> = HashMap::new();
    Ok(text
        .lines()
        .map(str::trim_end)
        .filter(|line| line.starts_with("40 ") && seen.insert(*line))
        .filter_map(|line| sid_report(line, columns))
        .map(|mut item| {
            let count = taken.entry(item.id.clone()).or_default();
            *count += 1;
            if *count > 1 {
                item.id = format!("{}-{count}", item.id);
            }
            item
        })
        .collect())
}

/// One report of a kind whose `columns` it fills; nothing when it has none of them, or no
/// date and start time.
fn sid_report(line: &str, columns: &[SidColumn]) -> Option<Item> {
    let line = format!("{line:<80}");
    let cell = |at: &std::ops::Range<usize>| line.get(at.clone()).unwrap_or("");
    let filled = |column: &&SidColumn| !matches!(cell(&column.at).trim(), "" | "*");
    if !columns.iter().any(|column| filled(&column)) {
        return None;
    }
    let day = sid_day(cell(&(5..11)))?;
    let start = sid_time(day, cell(&(13..17)))?;
    let mut attributes = Map::new();
    let mut shifted = false;
    for column in columns.iter().chain(&SID_COMMON).filter(filled) {
        match (column.read)(cell(&column.at)) {
            Some(value) => {
                attributes.insert(column.name.to_owned(), value);
            }
            None => shifted = true,
        }
    }
    let mut later = |at: std::ops::Range<usize>| {
        let text = cell(&at);
        let time = sid_time(day, text).map(|time| sid_after(time, start));
        shifted |= !text.trim().is_empty() && time.is_none();
        time
    };
    let stop = later(18..22).unwrap_or(start);
    if let Some(peak) = later(23..27).and_then(time_value) {
        attributes.insert("peak_time".to_owned(), peak);
    }
    for (name, at) in [
        ("begin_qualifier", 17),
        ("end_qualifier", 22),
        ("peak_qualifier", 27),
    ] {
        match sid_qualifier(cell(&(at..at + 1))) {
            Ok(Some(qualifier)) => {
                attributes.insert(name.to_owned(), Value::from(qualifier));
            }
            Ok(None) => {}
            Err(()) => shifted = true,
        }
    }
    if shifted {
        attributes.insert("report".to_owned(), Value::from(line.trim_end()));
    }
    let station = cell(&(69..74)).trim();
    let transmitter = cell(&(51..55)).trim();
    Some(Item {
        id: format!(
            "{}-{}-{station}-{transmitter}",
            sid_day_text(day),
            cell(&(13..17))
        ),
        start,
        stop,
        attributes,
    })
}

fn sid_day_text(day: time::Date) -> String {
    format!("{}{:02}{:02}", day.year(), u8::from(day.month()), day.day())
}

/// The day of a report, `yymmdd`.
fn sid_day(text: &str) -> Option<time::Date> {
    let digits = |at: std::ops::Range<usize>| text.get(at)?.parse::<u8>().ok();
    let year = i32::from(digits(0..2)?);
    let year = year + if year >= SID_FIRST_YEAR { 1900 } else { 2000 };
    let month = time::Month::try_from(digits(2..4)?).ok()?;
    time::Date::from_calendar_date(year, month, digits(4..6)?).ok()
}

/// A time of a report, `hhmm`, on its day.
fn sid_time(day: time::Date, text: &str) -> Option<Timestamp> {
    if text.len() != 4 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    on_day(day, text[..2].parse().ok()?, text[2..].parse().ok()?, 0.0)
}

/// An end or a maximum earlier than the start is on the next day.
fn sid_after(time: Timestamp, start: Timestamp) -> Timestamp {
    const DAY_MICROS: i128 = 86_400_000_000;
    if time < start {
        Timestamp::from_unix_micros(time.unix_micros() + DAY_MICROS).unwrap_or(time)
    } else {
        time
    }
}

/// D after, E before, U uncertain; a blank is none, anything else is a shifted column.
fn sid_qualifier(text: &str) -> Result<Option<&'static str>, ()> {
    match text {
        "D" => Ok(Some("after")),
        "E" => Ok(Some("before")),
        "U" => Ok(Some("uncertain")),
        " " | "" => Ok(None),
        _ => Err(()),
    }
}

/// S sudden, SL slow, G gradual.
fn sid_dropout(text: &str) -> Option<Value> {
    matches!(text.trim(), "S" | "SL" | "G").then(|| Value::from(text.trim()))
}

/// From 1- (weakest) to 3+ (strongest), as text so that 1 and 1+ read alike.
fn sid_importance(text: &str) -> Option<Value> {
    let text = text.trim();
    let mut chars = text.chars();
    let digit = chars.next().is_some_and(|c| c.is_ascii_digit());
    let sign = chars.as_str();
    (digit && matches!(sign, "" | "+" | "-")).then(|| Value::from(text))
}

fn sid_percent(text: &str) -> Option<Value> {
    text.trim()
        .parse::<u8>()
        .ok()
        .filter(|percent| *percent <= 100)
        .map(Value::from)
}

/// A signed whole number whose sign can stand apart from its digits: `- 36`.
fn sid_signed(text: &str) -> Option<Value> {
    let joined: String = text.split_whitespace().collect();
    joined.parse::<i32>().ok().map(Value::from)
}

/// A Doppler shift written in tenths of a hertz without the point (format F2.1).
fn sid_tenths(text: &str) -> Option<Value> {
    let joined: String = text.split_whitespace().collect();
    let tenths = joined.parse::<i32>().ok()?;
    Some(Value::from(f64::from(tenths) / 10.0))
}

fn sid_definiteness(text: &str) -> Option<Value> {
    text.trim()
        .parse::<u8>()
        .ok()
        .filter(|rating| *rating <= 5)
        .map(Value::from)
}

/// Call letters and frequency, four characters: 2 letters and 2 digits, or 3 and 1.
fn sid_transmitter(text: &str) -> Option<Value> {
    (text.len() == 4 && text.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then(|| Value::from(text))
}

fn sid_station(text: &str) -> Option<Value> {
    Some(Value::from(text.trim()))
}

/// A column the format leaves blank: anything in it is a shifted line.
fn sid_blank(_text: &str) -> Option<Value> {
    None
}

/// The kinds whose columns the 1965-1968 reports share with the 1969 format; the Doppler
/// column (47-49) is not one, as these years write other things there.
const SID_EARLY_KINDS: [(&str, std::ops::Range<usize>); 5] = [
    ("swf", 28..32),
    ("scna", 32..37),
    ("sea", 37..39),
    ("spa", 39..43),
    ("ses", 43..46),
];

/// NOAA's SID reports of 1958-1968, whose layout NCEI does not document: only the day and
/// the times (with their qualifiers) sit where the 1969 format has them, and from 1965 the
/// kind's columns. Each line keeps its text as `report`. A `K` line repeats a report's
/// times to carry more of its text and joins that report; a line without a start time
/// continues a report the sorted file has moved away from, and is left out.
fn sid_early_reports(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut items: Vec<Item> = Vec::new();
    let mut by_times: HashMap<String, usize> = HashMap::new();
    let mut taken: HashMap<String, usize> = HashMap::new();
    for line in text.lines().map(str::trim_end) {
        let Some(times) = line.get(5..27).filter(|_| line.starts_with("40 ")) else {
            continue;
        };
        let times = format!("{}{}", &times[..6], &times[8..]);
        let continued = line.get(12..13) == Some("K");
        if let Some(&at) = by_times.get(&times).filter(|_| continued) {
            let report = items[at].attributes["report"].as_str().unwrap_or_default();
            let joined = format!("{report}\n{line}");
            items[at].attributes["report"] = Value::from(joined);
            continue;
        }
        let Some(mut item) = sid_early_report(line) else {
            continue;
        };
        let count = taken.entry(item.id.clone()).or_default();
        *count += 1;
        if *count > 1 {
            item.id = format!("{}-{count}", item.id);
        }
        by_times.entry(times).or_insert(items.len());
        items.push(item);
    }
    Ok(items)
}

fn sid_early_report(line: &str) -> Option<Item> {
    let padded = format!("{line:<80}");
    let cell = |at: std::ops::Range<usize>| &padded[at];
    let day = sid_day(cell(5..11))?;
    let start = sid_time(day, cell(13..17))?;
    let stop = sid_time(day, cell(18..22)).map_or(start, |stop| sid_after(stop, start));
    let mut attributes = Map::new();
    if let Some(peak) =
        sid_time(day, cell(23..27)).and_then(|peak| time_value(sid_after(peak, start)))
    {
        attributes.insert("peak_time".to_owned(), peak);
    }
    for (name, at) in [
        ("begin_qualifier", 17),
        ("end_qualifier", 22),
        ("peak_qualifier", 27),
    ] {
        if let Ok(Some(qualifier)) = sid_qualifier(cell(at..at + 1)) {
            attributes.insert(name.to_owned(), Value::from(qualifier));
        }
    }
    if let Some(kind) = sid_early_kind(day, &padded) {
        attributes.insert("kind".to_owned(), Value::from(kind));
    }
    attributes.insert("report".to_owned(), Value::from(line));
    Some(Item {
        id: format!("{}-{}", sid_day_text(day), cell(13..17)),
        start,
        stop,
        attributes,
    })
}

/// The kind of a 1965-1968 report, when exactly one kind's columns are filled.
fn sid_early_kind(day: time::Date, line: &str) -> Option<&'static str> {
    let mut filled = SID_EARLY_KINDS
        .iter()
        .filter(|(_, at)| !line[at.clone()].trim().is_empty());
    match (day.year() >= 1965, filled.next(), filled.next()) {
        (true, Some((kind, _)), None) => Some(kind),
        _ => None,
    }
}

/// Yermolaev's solar wind types of the kind `part`, every yearly file read together: one
/// line per interval, `type year doy month day hour hour-of-year` for its first and last
/// hours, then its length in hours. A type ending in `?` is uncertain.
fn yermolaev_types(text: &str, part: &str) -> Result<Vec<Item>, String> {
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|cells| cells.first().map(|kind| kind.trim_end_matches('?')) == Some(part))
        .map(|cells| yermolaev_interval(&cells))
        .collect()
}

fn yermolaev_interval(cells: &[&str]) -> Result<Item, String> {
    let [
        kind,
        year,
        doy,
        _,
        _,
        hour,
        _,
        end_year,
        end_doy,
        _,
        _,
        end_hour,
        _,
        _,
    ] = cells
    else {
        return Err(format!("not 14 cells: {cells:?}"));
    };
    let hour_at = |year: &str, doy: &str, hour: &str| -> Result<Timestamp, String> {
        utc_doy(
            number(year, "year")?,
            number(doy, "day")?,
            number(hour, "hour")?,
            0,
            0.0,
        )
        .ok_or_else(|| format!("bad hour in {cells:?}"))
    };
    let start = hour_at(year, doy, hour)?;
    let last = hour_at(end_year, end_doy, end_hour)?;
    let stop = Timestamp::from_unix_micros(last.unix_micros() + 3_600_000_000)
        .ok_or_else(|| format!("bad end in {cells:?}"))?;
    let mut attributes = Map::new();
    if kind.ends_with('?') {
        attributes.insert("uncertain".to_owned(), Value::from(true));
    }
    Ok(Item {
        id: format!("{year}-{doy:0>3}-{hour:0>2}"),
        start,
        stop,
        attributes,
    })
}

/// The legs whose crossings lie far inside the model bow shock, down the tail, and may be
/// magnetopause or lobe boundaries (the database's open entries), as (pass, leg).
const WIND_TAIL_LEGS: [(&str, &str); 11] = [
    ("30", "out"),
    ("32", "out"),
    ("33", "out"),
    ("34", "out"),
    ("44", "out"),
    ("54", "out"),
    ("55", "out"),
    ("58", "out"),
    ("61", "in"),
    ("68", "out"),
    ("69", "out"),
];

/// Martinovic's Wind bow shock crossings, from the per-crossing positions file: the
/// crossing time, its pass and leg, its direction and the GSM position.
fn wind_bow_shock(text: &str, _part: &str) -> Result<Vec<Item>, String> {
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|error| error.to_string())?.clone();
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let cell = |name: &str| {
                headers
                    .iter()
                    .position(|header| header == name)
                    .and_then(|at| record.get(at))
                    .ok_or_else(|| format!("no {name} in {record:?}"))
            };
            let time = cell("time")?;
            let at = Timestamp::parse(time).ok_or_else(|| format!("bad time {time:?}"))?;
            let (pass, leg) = (cell("pass_id")?, cell("sc_direction")?);
            let mut attributes = Map::new();
            attributes.insert("pass".to_owned(), Value::from(number::<u8>(pass, "pass")?));
            attributes.insert(
                "leg".to_owned(),
                Value::from(wind_side(leg, "inbound", "outbound")?),
            );
            let crossing = wind_side(cell("crossing_direction")?, "entry", "exit")?;
            attributes.insert("crossing".to_owned(), Value::from(crossing));
            for (column, name) in [("x", "x_gsm_re"), ("y", "y_gsm_re"), ("z", "z_gsm_re")] {
                let position: f64 = number(cell(column)?, column)?;
                attributes.insert(
                    name.to_owned(),
                    Value::from((position * 100.0).round() / 100.0),
                );
            }
            if WIND_TAIL_LEGS.contains(&(pass, leg)) {
                attributes.insert("tail".to_owned(), Value::from(true));
            }
            Ok(point(time.to_owned(), at, attributes))
        })
        .collect()
}

fn wind_side(
    cell: &str,
    inward: &'static str,
    outward: &'static str,
) -> Result<&'static str, String> {
    match cell {
        "in" => Ok(inward),
        "out" => Ok(outward),
        _ => Err(format!("neither in nor out: {cell:?}")),
    }
}

fn event(list: &List, item: Item) -> EventRecord {
    let uuid = Uuid::new_v5(&NAMESPACE, format!("{}/{}", list.key, item.id).as_bytes());
    let mut event = EventRecord::new(uuid.to_string(), item.start, item.stop);
    event.attributes = item.attributes;
    event
}

fn fetched(list: &List, events: Result<Vec<EventRecord>, String>) -> Fetched {
    Fetched {
        key: list.key.to_owned(),
        folder: list.folder.to_owned(),
        name: list.name.to_owned(),
        description: format!("{} Cite: {}", list.about, list.credit),
        url: list.url.to_owned(),
        catalogue: Uuid::new_v5(&NAMESPACE, list.key.as_bytes()).to_string(),
        columns: Vec::new(),
        events,
    }
}

/// The list's events, read from every file it is spread over; a file without an event means
/// its layout changed.
fn events(list: &List, texts: &[String]) -> Result<Vec<EventRecord>, String> {
    let mut events = Vec::new();
    for text in texts {
        let items = (list.read)(text, list.part)?;
        if items.is_empty() {
            return Err("no event found, has the file layout changed?".to_owned());
        }
        events.extend(items.into_iter().map(|item| event(list, item)));
    }
    Ok(events)
}

/// What the lists are downloaded with: the client, and where files are kept between runs,
/// when a run gives a place.
struct Web<'a> {
    http: &'a reqwest::Client,
    cache: Option<&'a Path>,
    hosts: super::patient::Hosts,
}

async fn fetch(web: &Web<'_>, url: &str) -> Result<Vec<u8>, String> {
    match web.cache {
        Some(cache) => {
            super::patient::fetch_kept(web.http, url, BUSY_PAUSE, cache, &web.hosts).await
        }
        None => super::patient::fetch(web.http, url, BUSY_PAUSE).await,
    }
}

async fn download(web: &Web<'_>, url: &str) -> Result<String, String> {
    Ok(lossy(&fetch(web, url).await?))
}

/// Lenient: some headers carry a name in another encoding (Wang's list at CDAWeb).
fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The text of each file in `archive` whose name fits `pattern`, in name order.
fn unzipped(archive: &[u8], pattern: &str) -> Result<Vec<String>, String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive))
        .map_err(|error| format!("not a zip archive: {error}"))?;
    let mut names = zip
        .file_names()
        .map(|name| name.map(String::from))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("a damaged zip archive: {error}"))?;
    names.retain(|name| linked(pattern, name));
    names.sort();
    if names.is_empty() {
        return Err(format!(
            "no file like {pattern} in the archive, has it changed?"
        ));
    }
    let mut left = MAX_UNZIPPED;
    names
        .iter()
        .map(|name| {
            let file = zip
                .by_name(name)
                .map_err(|error| format!("{name}: {error}"))?;
            let mut text = String::new();
            file.take(left as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|error| format!("{name}: {error}"))?;
            left = left
                .checked_sub(text.len())
                .ok_or_else(|| format!("the archive holds over {MAX_UNZIPPED} bytes of text"))?;
            Ok(text)
        })
        .collect()
}

/// The pages `index` links to that fit `pattern`, as absolute URLs, each once, in order.
fn linked_pages(index: &str, html: &str, pattern: &str) -> Result<Vec<String>, String> {
    let base = reqwest::Url::parse(index).map_err(|error| format!("{index}: {error}"))?;
    let page = scraper::Html::parse_document(html);
    let anchors = scraper::Selector::parse("a[href]").expect("a valid selector");
    let mut urls: Vec<String> = page
        .select(&anchors)
        .filter_map(|anchor| anchor.value().attr("href"))
        .map(|href| href.trim().trim_start_matches("./"))
        .filter(|href| linked(pattern, href))
        .filter_map(|href| base.join(href).ok().map(String::from))
        .collect();
    urls.sort();
    urls.dedup();
    match urls.is_empty() {
        true => Err(format!(
            "{index} links to no page like {pattern}, has the site changed?"
        )),
        false => Ok(urls),
    }
}

/// What a run has downloaded so far, by URL: the bytes, or why they could not be had.
type Downloaded = HashMap<String, Result<Vec<u8>, String>>;

/// The list's files; a file or a linking page several lists share (SHARP's, a zip archive) is
/// asked for once a run, whether it came or not.
async fn texts(
    web: &Web<'_>,
    files: &Files,
    downloaded: &mut Downloaded,
) -> Result<Vec<String>, String> {
    match files {
        Files::Kept(text) => Ok(vec![(*text).to_owned()]),
        Files::Linked { index, pattern } => {
            let page = lossy(&once(web, index, downloaded).await?);
            remote(web, &linked_pages(index, &page, pattern)?, downloaded).await
        }
        Files::Mirrored { urls, answered } => {
            mirrored(web, urls, *answered).await.map(|text| vec![text])
        }
        Files::Remote(urls) => remote(web, urls, downloaded).await,
        Files::Zipped { url, pattern } => unzipped(&once(web, url, downloaded).await?, pattern),
        Files::Together(urls) => {
            let texts = remote(web, urls, downloaded).await?;
            Ok(vec![texts.join(FILE_BREAK)])
        }
        Files::Posted { url, form } => {
            if !downloaded.contains_key(*url) {
                let answer = super::patient::post_form(web.http, url, form, BUSY_PAUSE).await;
                downloaded.insert((*url).to_owned(), answer);
            }
            Ok(vec![lossy(&downloaded[*url].clone()?)])
        }
    }
}

/// `url`'s bytes, downloaded once per run however many lists read them.
async fn once(web: &Web<'_>, url: &str, downloaded: &mut Downloaded) -> Result<Vec<u8>, String> {
    if !downloaded.contains_key(url) {
        downloaded.insert(url.to_owned(), fetch(web, url).await);
    }
    downloaded[url].clone()
}

/// Each of `urls`, downloaded once per run however many lists read it.
async fn remote(
    web: &Web<'_>,
    urls: &[impl AsRef<str>],
    downloaded: &mut Downloaded,
) -> Result<Vec<String>, String> {
    let mut texts = Vec::with_capacity(urls.len());
    for url in urls {
        texts.push(lossy(&once(web, url.as_ref(), downloaded).await?));
    }
    Ok(texts)
}

/// The first answer from `urls` that `answered` accepts, trying them all again after a pause
/// when none does; the last round's failures when none ever does.
async fn mirrored(
    web: &Web<'_>,
    urls: &[&str],
    answered: fn(&str) -> Result<(), String>,
) -> Result<String, String> {
    let mut failures = Vec::new();
    for round in 0..MIRROR_ROUNDS {
        if round > 0 {
            tokio::time::sleep(MIRROR_PAUSE).await;
        }
        failures.clear();
        for url in urls {
            match download(web, url).await {
                Ok(text) => match answered(&text) {
                    Ok(()) => return Ok(text),
                    Err(error) => failures.push(format!("{url}: {error}")),
                },
                Err(error) => failures.push(format!("{url}: {error}")),
            }
        }
    }
    Err(failures.join("; "))
}

/// One list read from its files.
async fn read(web: &Web<'_>, list: &List, downloaded: &mut Downloaded) -> Fetched {
    let events = match texts(web, &list.files, downloaded).await {
        Ok(texts) => events(list, &texts),
        Err(error) => Err(error),
    };
    fetched(list, events)
}

/// The order a run reads the lists in: the tables built into the server first, as they need
/// no network, so a deploy publishes a new or corrected one within seconds; within each kind,
/// a list never written to its catalogue (new) before those refreshed before.
// simplify: a remote list whose definition changed but whose key did not is read in its
// usual place; per-list fingerprints would put it first.
fn in_run_order<'a>(
    lists: impl Iterator<Item = &'a List>,
    refreshed: &HashMap<String, Timestamp>,
) -> Vec<&'a List> {
    let mut ordered: Vec<&List> = lists.collect();
    ordered.sort_by_key(|list| {
        let remote = !matches!(list.files, Files::Kept(_));
        (remote, refreshed.contains_key(list.key))
    });
    ordered
}

/// What the lists are, as built: their descriptions, where their files are, and the kept
/// tables themselves. A new list, or a corrected table, changes it.
// simplify: a change to a reader alone (`read`) is not seen; it waits for the weekly run.
fn fingerprint<'a>(lists: impl IntoIterator<Item = &'a List>) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for list in lists {
        let files: Vec<&str> = match &list.files {
            Files::Remote(urls) | Files::Together(urls) => urls.to_vec(),
            Files::Mirrored { urls, .. } => urls.to_vec(),
            Files::Kept(text) => vec![text],
            Files::Linked { index, pattern }
            | Files::Zipped {
                url: index,
                pattern,
            } => {
                vec![index, pattern]
            }
            Files::Posted { url, form } => std::iter::once(*url)
                .chain(form.iter().flat_map(|(name, value)| [*name, *value]))
                .collect(),
        };
        let described = [
            list.key,
            list.folder,
            list.name,
            list.about,
            list.credit,
            list.url,
            list.part,
        ];
        for part in described.into_iter().chain(files) {
            hash.update(part.as_bytes());
            hash.update([0]);
        }
    }
    format!("{:x}", hash.finalize())
}

#[async_trait]
impl Provider for Literature {
    fn id(&self) -> &'static str {
        "literature"
    }

    fn source(&self) -> &'static str {
        "Published lists"
    }

    fn default_schedule(&self) -> &'static str {
        "45 6 * * 1"
    }

    fn built(&self) -> Option<String> {
        Some(fingerprint(lists()))
    }

    async fn fetch(
        &self,
        http: &reqwest::Client,
        _settings: &Value,
        refreshed: &HashMap<String, Timestamp>,
    ) -> Result<Vec<Fetched>, String> {
        let web = Web {
            http,
            cache: None,
            hosts: Default::default(),
        };
        let mut downloaded = HashMap::new();
        let mut fetched_lists = Vec::new();
        for list in in_run_order(lists(), refreshed) {
            fetched_lists.push(read(&web, list, &mut downloaded).await);
        }
        Ok(fetched_lists)
    }

    async fn fetch_each(
        &self,
        ask: super::Ask<'_>,
        out: tokio::sync::mpsc::Sender<Fetched>,
    ) -> Result<(), String> {
        let web = Web {
            http: ask.http,
            cache: Some(ask.cache),
            hosts: Default::default(),
        };
        let mut downloaded = HashMap::new();
        for list in in_run_order(lists(), ask.refreshed) {
            if out
                .send(read(&web, list, &mut downloaded).await)
                .await
                .is_err()
            {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const JUNO_MP: &str = include_str!("../../tests/fixtures/relay/literature_jupiter_mp.csv");
    const CASSINI_FILE: &str = include_str!("../../tests/fixtures/relay/literature_saturn.txt");
    const MESSENGER_BS_IN: &str =
        include_str!("../../tests/fixtures/relay/literature_mercury_bs_in.txt");
    const AKR: &str = include_str!("../../tests/fixtures/relay/literature_akr.json");
    const SITL: &str = include_str!("../../tests/fixtures/relay/literature_sitl.csv");
    const LINKCAT: &str = include_str!("../../tests/fixtures/relay/literature_linkcat.txt");
    const ICME_MULTI: &str =
        include_str!("../../tests/fixtures/relay/literature_icme_multicatalog.csv");
    const LLAMAICE: &str = include_str!("../../tests/fixtures/relay/literature_llamaice.csv");
    const LLAMAICE_SOURCES: &str =
        include_str!("../../tests/fixtures/relay/literature_llamaice_sources.dat");

    fn at(text: &str) -> Timestamp {
        Timestamp::parse(text).unwrap()
    }

    #[test]
    fn a_juno_crossing_is_a_point_with_its_direction_and_position() {
        let items = juno_crossings(JUNO_MP, "").unwrap();
        assert_eq!(items.len(), 4);
        let first = &items[0];
        assert_eq!(first.id, "MP1");
        assert_eq!(
            (first.start, first.stop),
            (at("2016-06-25T21:20:00Z"), at("2016-06-25T21:20:00Z"))
        );
        assert_eq!(first.attributes["direction"], json!("in"));
        assert_eq!(first.attributes["x_jss_rj"], json!(5.744));
        assert_eq!(first.attributes["pdyn_npa"], json!(0.067));
        let with_nan = &items[3];
        assert!(
            !with_nan
                .attributes
                .values()
                .any(|value| value == &json!("nan"))
        );
    }

    #[test]
    fn cassini_crossings_split_by_boundary_and_skip_missing_positions() {
        let magnetopause = cassini_crossings(CASSINI_FILE, "MP").unwrap();
        assert_eq!(magnetopause.len(), 2);
        assert_eq!(
            magnetopause[0].start,
            at("2004-06-28T18:43:00Z"),
            "day 180 of 2004"
        );
        assert_eq!(magnetopause[0].attributes["direction"], json!("in"));
        assert_eq!(magnetopause[1].attributes["direction"], json!("out"));
        assert_eq!(magnetopause[0].attributes["x_rs"], json!(16.97));
        let bow_shock = cassini_crossings(CASSINI_FILE, "BS").unwrap();
        assert_eq!(bow_shock.len(), 1, "data gaps are not crossings");
        assert!(
            !bow_shock[0].attributes.contains_key("x_rs"),
            "0 0 0 is no position"
        );
    }

    #[test]
    fn a_name_gives_years_not_dates_cut_short() {
        let cut_short = regex::Regex::new(r"\b\d{1,2} [A-Z][a-z]?-\d").unwrap();
        let broken: Vec<_> = LISTS
            .iter()
            .map(|list| list.name)
            .filter(|name| cut_short.is_match(name))
            .collect();
        assert_eq!(broken, Vec::<&str>::new());
    }

    #[test]
    fn a_messenger_crossing_spans_from_its_first_to_its_last() {
        let items = messenger_crossings(MESSENGER_BS_IN, "").unwrap();
        assert_eq!(items.len(), 6);
        assert_eq!(
            items[5].stop,
            at("2011-05-07T18:29:59.8Z"),
            "a negative second, from rounding"
        );
        assert_eq!(items[0].start, at("2011-03-23T23:46:56.5Z"));
        assert_eq!(items[0].stop, at("2011-03-23T23:59:41.3Z"));
        assert_eq!(items[0].attributes["crossing"], json!("multiple"));
        assert_eq!(
            items[2].stop,
            at("2011-03-25T01:00:02.2Z"),
            "a one-digit second"
        );
        let single = &items[3];
        assert_eq!(single.attributes["crossing"], json!("single"));
        assert!(
            single.start <= single.stop,
            "its two times differ by rounding"
        );
    }

    #[test]
    fn an_akr_burst_spans_its_time_frequency_outline() {
        let items = akr_bursts(AKR, "").unwrap();
        assert_eq!(items.len(), 2);
        let first = &items[0];
        assert_eq!(
            first.start,
            Timestamp::from_unix_nanos(798_597_938_992_828_000).unwrap()
        );
        assert!(first.stop > first.start);
        assert_eq!(first.attributes["f_min_khz"], json!(80.0));
        assert_eq!(first.attributes["lt_gse_h"], json!(12.915667987497772));
        assert!(first.attributes.contains_key("radius_re"));
    }

    #[test]
    fn the_kept_ballerini_table_reads_whole() {
        let items = kept_table(include_str!("data/ballerini_2024_magnetopause.csv"), "").unwrap();
        assert_eq!(items.len(), 146);
        assert_eq!(items[0].start, at("2015-09-02T15:26:26.4Z"));
        assert_eq!(items[0].stop, at("2015-09-02T15:26:29.6Z"));
        assert_eq!(items[0].attributes["hodogram"], json!("other"));
        assert_eq!(items[0].attributes["width_km"], json!(540.46));
    }

    #[test]
    fn the_kept_fuselier_table_is_fifteen_crossings_at_their_minute() {
        let items = kept_table(include_str!("data/fuselier_2026_multiple_xlines.csv"), "").unwrap();
        assert_eq!(items.len(), 15);
        assert_eq!(items[0].start, at("2017-12-29T04:01:00Z"));
        assert_eq!(items[0].stop, items[0].start);
        assert_eq!(items[7].attributes["imf_bx_over_b"], json!(-0.2));
        assert_eq!(
            items[1].attributes["multiple_reconnection_in_llbl"],
            json!("no")
        );
        assert!(
            !items[1]
                .attributes
                .contains_key("multiple_reconnection_in_msbl")
        );
        assert!(
            LISTS
                .iter()
                .any(|list| list.key == "mms-multiple-xlines-fuselier")
        );
    }

    #[test]
    fn the_turner_bubbles_join_tables_one_and_two_and_last_their_duration() {
        let items = kept_table(include_str!("data/turner_2020_foreshock_bubbles.csv"), "").unwrap();
        assert_eq!(items.len(), 10);
        assert_eq!(items[0].start, at("2017-12-18T12:56:00Z"));
        assert_eq!(items[0].stop, at("2017-12-18T12:56:52Z"));
        assert_eq!(items[0].attributes["sw_fast_mach"], json!(7.7));
        assert_eq!(items[0].attributes["magnetic_holes_in_core"], json!(6.0));
        assert_eq!(items[8].attributes["age_s"], json!(275.0));
        assert!(!items[9].attributes.contains_key("age_s"));
        assert!(
            LISTS
                .iter()
                .any(|list| list.key == "mms-foreshock-bubbles-turner")
        );
    }

    #[test]
    fn the_ma_cmes_are_tables_one_and_two_as_printed() {
        let stealth = kept_table(include_str!("data/ma_2010_stealth_cmes.csv"), "").unwrap();
        let with_lcs = kept_table(include_str!("data/ma_2010_cmes_with_lcs.csv"), "").unwrap();
        assert_eq!(
            (stealth.len(), with_lcs.len()),
            (11, 23),
            "34 Earth-sided CMEs"
        );
        assert_eq!(stealth[0].start, at("2009-01-07T17:37:00Z"));
        assert_eq!(
            stealth[0].attributes["character"],
            json!("Cup-shaped, blowout")
        );
        assert_eq!(
            stealth[1].attributes["disk_cme_time"],
            json!("2009-01-09T04:07:00Z")
        );
        assert_eq!(with_lcs[22].attributes["lcs"], json!("Filament eruption"));
        assert_eq!(with_lcs[9].attributes["disk_width_deg"], json!(160.0));
    }

    #[test]
    fn the_voyager_crossings_run_forward_even_when_the_table_does_not() {
        let crossings = kept_table(include_str!("data/choi_2025_voyager2_hcs.csv"), "").unwrap();
        assert_eq!(crossings.len(), 188);
        let fourteenth = &crossings[13];
        assert_eq!(fourteenth.start, at("1978-03-27T20:44:52Z"));
        assert_eq!(fourteenth.stop, at("1978-03-27T21:18:11Z"));
        assert_eq!(fourteenth.attributes["end_before_start"], json!("yes"));
        assert_eq!(crossings[187].attributes["seq"], json!(188.0));
    }

    #[test]
    fn a_sbcross_row_is_a_sector_boundary_crossing() {
        let crossings =
            sbcross(include_str!("../../tests/fixtures/relay/sbcross.csv"), "").unwrap();
        assert_eq!(crossings.len(), 5);
        assert_eq!(crossings[0].start, at("1995-01-02T04:00:00Z"));
        assert_eq!(crossings[0].stop, at("1995-01-02T07:00:00Z"));
        let first = &crossings[0].attributes;
        assert_eq!(first["polarity"], json!("+,-"));
        assert_eq!(first["confidence"], json!("low"));
        assert_eq!(first["cme"], json!(false));
        assert!(!first.contains_key("cme_position"), "no CME, no position");
        assert_eq!(first["speed_avg_km_s"], json!(342.8));
        assert_eq!(crossings[1].attributes["cme_position"], json!("overlap"));
        assert_eq!(crossings[2].attributes["cme_position"], json!("before"));
        assert!(
            !crossings[3].attributes.contains_key("thickness_km"),
            "empty: left out"
        );
        assert!(sbcross("Start Time,End Time\nnot a time,x\n", "").is_err());
    }

    #[test]
    fn a_wso_tilt_row_is_its_carrington_rotation() {
        let page = include_str!("../../tests/fixtures/relay/wso_tilts.html");
        let rotations = wso_tilts(page, "").unwrap();
        assert_eq!(rotations.len(), 4);
        assert_eq!(rotations[0].start, at("1976-05-27T15:00:00Z"));
        assert_eq!(
            rotations[0].stop,
            at("1976-06-23T21:00:00Z"),
            "to the next rotation"
        );
        assert_eq!(rotations[0].attributes["carrington_rotation"], json!(1642));
        assert_eq!(rotations[0].attributes["l_s_deg"], json!(-15.5));
        let lasts = |item: &Item| item.stop.unix_micros() - item.start.unix_micros();
        assert_eq!(
            lasts(&rotations[2]),
            2_356_585_920_000,
            "1645 is not the next row"
        );
        let last = &rotations[3];
        assert_eq!(last.attributes["carrington_rotation"], json!(2302));
        assert_eq!(
            lasts(last),
            2_356_585_920_000,
            "the last one lasts a rotation"
        );
        assert!(wso_tilts("<html>no table</html>", "").is_err());
    }

    #[test]
    fn the_bernold_fine_structures_are_table_one_as_printed() {
        let items = kept_table(
            include_str!("data/bernold_1980_type4_fine_structures.csv"),
            "",
        )
        .unwrap();
        assert_eq!(items.len(), 29);
        assert_eq!(items[0].start, at("1977-12-24T13:03:55Z"));
        assert_eq!(items[0].stop, at("1977-12-24T13:05:35Z"));
        assert_eq!(items[0].attributes["characteristic"], json!("rain"));
        assert_eq!(items[0].attributes["sweeps_per_s"], json!(8.0));
        assert_eq!(items[26].attributes["figure"], json!("Fig. 26"));
        assert_eq!(
            items[28].start,
            at("1978-10-13T12:54:35Z"),
            "as Table I prints it"
        );
        let list = LISTS
            .iter()
            .find(|list| list.key == "eth-type-iv-fine-structures-bernold");
        assert!(list.unwrap().about.contains("12:59:35"));
    }

    #[test]
    fn the_direcd_cmes_join_tables_one_and_three_and_last_their_dimming() {
        let items = kept_table(include_str!("data/jain_2026_direcd.csv"), "").unwrap();
        assert_eq!(items.len(), 31);
        assert_eq!(items[0].start, at("2021-09-28T05:23:00Z"));
        assert_eq!(items[0].stop, at("2021-09-28T07:52:00Z"));
        assert_eq!(items[0].attributes["inclination_deg"], json!(8.1));
        assert_eq!(items[0].attributes["dst_observed_nt"], json!(-31.0));
        assert_eq!(items[22].stop, at("2025-05-31T00:51:00Z"), "past midnight");
        assert!(
            !items[8].attributes.contains_key("cme_speed_km_s"),
            "no speed in Table 3"
        );
        assert_eq!(items[26].attributes["quick_look_data"], json!("yes"));
        assert!(
            LISTS
                .iter()
                .any(|list| list.key == "sdo-cme-directions-direcd")
        );
    }

    #[test]
    fn the_turner_magnetic_holes_last_their_crossing_time() {
        let items = kept_table(include_str!("data/turner_2020_magnetic_holes.csv"), "").unwrap();
        assert_eq!(items.len(), 25);
        assert_eq!(items[1].start, at("2019-01-08T11:47:36.3Z"));
        assert_eq!(items[1].stop, at("2019-01-08T11:47:36.35Z"));
        assert_eq!(items[1].attributes["size_km"], json!(8.8));
        let list = LISTS
            .iter()
            .find(|list| list.key == "mms-magnetic-holes-in-foreshock-bubbles-turner");
        assert!(
            list.unwrap()
                .about
                .contains("not solar wind magnetic holes")
        );
    }

    #[test]
    fn the_lee_bubbles_are_twenty_three_points_at_their_minute() {
        let items = kept_table(include_str!("data/lee_2023_foreshock_bubbles.csv"), "").unwrap();
        assert_eq!(items.len(), 23);
        assert_eq!(items[0].start, at("2017-01-30T07:37:00Z"));
        assert_eq!(items[0].stop, items[0].start);
        assert_eq!(items[1].attributes["vx_min_over_vx0"], json!(0.03));
        assert_eq!(
            items[14].attributes["proton_flux_enhancement"],
            json!(-0.06)
        );
        assert_eq!(items[22].start, at("2019-01-25T06:50:00Z"));
        let list = LISTS
            .iter()
            .find(|list| list.key == "mms-foreshock-bubbles-lee");
        assert!(list.unwrap().credit.contains("no open licence"));
    }

    /// Rows of TUMS's export, as it gives them: a row repeated, blank references.
    const TUMS_SAMPLE: &str = r#"Date,Type,Mission,Planet,Reference,Doi
"1988-07-22 14:18:00.00",HFA,MGS,Mars,"Oieroset et al. (2001)",https://doi.org/10.1029/2000GL012289
"2015-01-01 19:55:35.00",SLAMS,Maven,Mars,"Wong Chan et al. (2026)",https://doi.org/10.1029/2025JA034918
"2007-08-09 17:58:18.00",HFA,Themis,Earth," "," "
"2008-10-04 14:30:55.00",SHFA,Themis,Earth," "," "
"2008-10-04 14:30:55.00",SHFA,Themis,Earth," "," "
"2006-09-15 04:18:00.00",FC,VEX,Venus,"Collinson et al. (2020)",https://doi.org/10.1029/2020JA028023
"2009-04-11 02:44:00.00",SLAMS,VEX,Venus," "," "
"1992-02-02 18:44:00.00",SLAMS,Ulysses,Jupiter,"Tsurutani et al. (1993)",https://doi.org/10.1029/93JA02586
"2016-06-15 17:15:00.00",HFA,Juno,Jupiter,"Valek et al. (2009)",https://doi.org/10.1029/2009GL037128
"#;

    fn tums_lists() -> impl Iterator<Item = &'static List> {
        LISTS.iter().filter(|list| list.key.starts_with("tums-"))
    }

    #[test]
    fn a_tums_row_goes_to_the_list_of_its_planet_and_type_with_its_mission_and_reference() {
        let hfa = tums(TUMS_SAMPLE, "Mars:HFA").unwrap();
        assert_eq!(hfa.len(), 1);
        assert_eq!(hfa[0].start, at("1988-07-22T14:18:00Z"));
        assert_eq!(hfa[0].stop, hfa[0].start);
        assert_eq!(hfa[0].attributes["mission"], json!("MGS"));
        assert_eq!(
            hfa[0].attributes["reference"],
            json!("Oieroset et al. (2001)")
        );
        assert_eq!(
            hfa[0].attributes["doi"],
            json!("https://doi.org/10.1029/2000GL012289")
        );
        let earth = tums(TUMS_SAMPLE, "Earth:HFA").unwrap();
        assert_eq!(earth[0].attributes["mission"], json!("THEMIS"));
        assert!(!earth[0].attributes.contains_key("reference"));
    }

    #[test]
    fn a_planets_rare_structures_go_to_its_other_list_and_a_repeated_row_counts_once() {
        let venus = tums(TUMS_SAMPLE, "Venus:*").unwrap();
        assert_eq!(venus.len(), 1);
        assert_eq!(venus[0].attributes["type"], json!("SLAMS"));
        assert_eq!(venus[0].attributes["mission"], json!("Venus Express"));
        assert_eq!(tums(TUMS_SAMPLE, "Jupiter:*").unwrap().len(), 2);
        assert_eq!(tums(TUMS_SAMPLE, "Earth:SHFA").unwrap().len(), 1);
    }

    #[test]
    fn every_tums_row_is_in_exactly_one_list() {
        let read: usize = tums_lists()
            .map(|list| tums(TUMS_SAMPLE, list.part).unwrap().len())
            .sum();
        assert_eq!(read, 8, "nine rows, one of them twice");
    }

    #[test]
    fn a_tums_row_no_list_takes_fails_the_read() {
        let more = format!("{TUMS_SAMPLE}\"2024-01-01 00:00:00.00\",FCB,MMS,Earth,\" \",\" \"\n");
        let error = tums(&more, "Earth:HFA").unwrap_err();
        assert!(error.contains("FCB at Earth"), "{error}");
    }

    #[test]
    fn the_tums_lists_post_for_the_export_and_credit_unam_word_for_word() {
        const SENTENCE: &str = "\"This paper uses data from the Database of Transient Upstream Mesoscale Structures, generated and maintained by the Universidad Nacional Autónoma de México.\"";
        assert_eq!(tums_lists().count(), 19);
        for list in tums_lists() {
            assert!(matches!(
                list.files,
                Files::Posted {
                    url: "https://tums.unam.mx/",
                    ..
                }
            ));
            assert!(list.credit.contains(SENTENCE), "{}", list.key);
            assert!(
                list.credit
                    .contains("cite the paper in each event's Reference")
            );
            assert!(
                list.folder
                    .starts_with("Literature/Upstream structures (TUMS)/")
            );
        }
    }

    #[tokio::test]
    async fn a_posted_file_is_downloaded_once_however_many_lists_read_it() {
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let seen = asked.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |form: axum::Form<Vec<(String, String)>>| {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move { format!("{:?}", form.0) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url: &'static str = format!("http://{}/", listener.local_addr().unwrap()).leak();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let files = Files::Posted {
            url,
            form: &[("export", "CSV")],
        };
        let (http, mut downloaded) = (reqwest::Client::new(), HashMap::new());
        let web = Web {
            http: &http,
            cache: None,
            hosts: Default::default(),
        };

        let first = texts(&web, &files, &mut downloaded).await.unwrap();
        let second = texts(&web, &files, &mut downloaded).await.unwrap();

        assert_eq!(first, [r#"[("export", "CSV")]"#]);
        assert_eq!(first, second);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_linking_page_is_asked_once_however_many_lists_follow_it() {
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            seen.lock().unwrap().push(uri.path().to_owned());
            async move {
                match uri.path() {
                    "/index" => Ok(axum::response::Html(r#"<a href="/list.csv">list</a>"#)),
                    "/list.csv" => Ok(axum::response::Html("events")),
                    _ => Err(axum::http::StatusCode::NOT_FOUND),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let linked = |path: &str| Files::Linked {
            index: format!("{host}{path}").leak(),
            pattern: "/list.csv",
        };
        let (there, gone) = (linked("/index"), linked("/gone"));
        let (http, mut downloaded) = (reqwest::Client::new(), HashMap::new());
        let web = Web {
            http: &http,
            cache: None,
            hosts: Default::default(),
        };

        for _ in 0..2 {
            assert_eq!(
                texts(&web, &there, &mut downloaded).await.unwrap(),
                ["events"]
            );
            texts(&web, &gone, &mut downloaded).await.unwrap_err();
        }

        assert_eq!(*asked.lock().unwrap(), ["/index", "/list.csv", "/gone"]);
    }

    #[tokio::test]
    async fn a_zip_archive_is_downloaded_once_however_many_lists_read_it() {
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let seen = asked.clone();
        let archive = zip_of(&[("lists/a.csv", "a"), ("lists/b.csv", "b")]);
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move || {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let archive = archive.clone();
                async move { archive }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url: &'static str = format!("http://{}/", listener.local_addr().unwrap()).leak();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (http, mut downloaded) = (reqwest::Client::new(), HashMap::new());
        let web = Web {
            http: &http,
            cache: None,
            hosts: Default::default(),
        };

        let a = Files::Zipped {
            url,
            pattern: "lists/a.csv",
        };
        let b = Files::Zipped {
            url,
            pattern: "lists/b.csv",
        };

        assert_eq!(texts(&web, &a, &mut downloaded).await.unwrap(), ["a"]);
        assert_eq!(texts(&web, &b, &mut downloaded).await.unwrap(), ["b"]);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn the_kept_tables_converted_from_supplements_read_whole() {
        let read = |text| kept_table(text, "").unwrap();
        let turbulence = read(include_str!("data/stawarz_2022_turbulence_intervals.csv"));
        assert_eq!(turbulence.len(), 60);
        assert_eq!(turbulence[0].start, at("2015-10-21T06:55:10Z"));
        assert_eq!(turbulence[0].stop, at("2015-10-21T07:03:45Z"));
        assert_eq!(
            turbulence[0].attributes["correlation_length_di"],
            json!(21.44)
        );

        let reconnection = read(include_str!("data/stawarz_2022_reconnection_events.csv"));
        assert_eq!(reconnection.len(), 256);
        assert_eq!(reconnection[0].start, at("2015-10-21T06:55:09.9969Z"));
        assert_eq!(reconnection[0].stop, at("2015-10-21T06:55:10.6530Z"));
        assert!(
            !reconnection[0].attributes.contains_key("mms1_dui_l_va"),
            "NaN is no value"
        );

        let solar_wind = read(include_str!(
            "data/olshevsky_2021_mms1_solar_wind_lpp_run.csv"
        ));
        assert_eq!(solar_wind.len(), 13164);
        assert_eq!(solar_wind[0].start, at("2015-09-09T20:16:27.302Z"));
        assert_eq!(solar_wind[0].attributes["confidence"], json!(0.959));
        assert_eq!(solar_wind[0].attributes["samples"], json!(24.0));

        let commencements = read(include_str!("data/isgi_sudden_commencements.csv"));
        assert_eq!(commencements.len(), 3836);
        assert_eq!(commencements[0].start, at("1869-01-20T07:54:00Z"));
        assert_eq!(
            commencements[0].attributes["record_collections"],
            json!("N S T")
        );
        let flare_effects = read(include_str!("data/isgi_solar_flare_effects.csv"));
        assert_eq!(flare_effects.len(), 1377);
        assert_eq!(flare_effects[0].attributes["confirmed"], json!("yes"));
        let quiet = read(include_str!("data/isgi_quiet_days.csv"));
        let disturbed = read(include_str!("data/isgi_disturbed_days.csv"));
        assert_eq!((quiet.len(), disturbed.len()), (11370, 5685));
        assert_eq!(quiet[0].start, at("1932-01-04T00:00:00Z"));
        assert_eq!(quiet[0].stop, at("1932-01-05T00:00:00Z"));
        let ck = read(include_str!("data/isgi_ck_days.csv"));
        assert_eq!(ck.len(), 26988);
        assert_eq!(ck[0].attributes["ck24"], json!("really_quiet"));
        assert!(!ck[0].attributes.contains_key("ck48"), "blank is no value");

        let ftes = read(include_str!("data/fear_2012_cluster_ftes.csv"));
        assert_eq!(ftes.len(), 446);
        assert_eq!(ftes[0].start, at("2002-11-10T09:52:00Z"));
        assert_eq!(ftes[0].stop, ftes[0].start);
        assert_eq!(ftes[0].attributes["imf_bz_gsm_nt"], json!(15.78));

        let boundaries = read(include_str!("data/svalgaard_sector_boundaries.csv"));
        assert_eq!(boundaries.len(), 932);
        assert_eq!(boundaries[0].start, at("1947-01-07T12:00:00Z"));
        assert_eq!(boundaries[0].stop, at("1947-01-08T12:00:00Z"));
        assert_eq!(
            boundaries[0].attributes["polarity_change"],
            json!("toward_to_away")
        );

        let sheets = read(include_str!(
            "data/gingell_2020_reconnecting_current_sheets.csv"
        ));
        assert_eq!(sheets.len(), 165);
        assert_eq!(sheets[0].stop, sheets[0].start);
        assert_eq!(sheets[0].attributes["DT_e_par_eV"], json!(-9.58));
        assert_eq!(sheets[0].attributes["dT_e_tot_eV"], json!(-3.19));
        assert!(
            !sheets[0].attributes.contains_key("v_sh_km_per_s"),
            "Inf is no value"
        );

        let sheath = read(include_str!("data/wang_2021_magnetosheath_intervals.csv"));
        assert_eq!(sheath.len(), 50);
        assert_eq!(
            sheath[0].attributes["shock_type"],
            json!("quasi-perpendicular")
        );

        let sirs = read(include_str!("data/chi_2018_sirs.csv"));
        assert_eq!(sirs.len(), 866);
        let met = sirs
            .iter()
            .filter(|sir| sir.attributes["interacted_with_icme"] == json!("yes"));
        assert_eq!(met.count(), 60);
        for key in [
            "mms-turbulence-stawarz",
            "mms-turbulence-reconnection-stawarz",
            "mms-bow-shock-current-sheets-gingell",
            "mms-magnetosheath-wang",
            "sirs-chi",
        ] {
            assert!(LISTS.iter().any(|list| list.key == key), "{key}");
        }
    }

    #[test]
    fn the_fingerprint_follows_a_kept_table() {
        let mut lists = LISTS.clone();
        let built = fingerprint(&lists);
        assert_eq!(fingerprint(&LISTS), built);
        lists[0].files = Files::Kept("start,stop\n");
        assert_ne!(fingerprint(&lists), built);
    }

    #[test]
    fn the_built_in_tables_are_read_first_and_new_lists_before_refreshed_ones() {
        let kept = |list: &List| matches!(list.files, Files::Kept(_));
        let (old_kept, new_kept) = (
            LISTS.iter().find(|list| kept(list)).unwrap(),
            LISTS.iter().rfind(|list| kept(list)).unwrap(),
        );
        let (old_remote, new_remote) = (
            LISTS.iter().find(|list| !kept(list)).unwrap(),
            LISTS.iter().rfind(|list| !kept(list)).unwrap(),
        );
        let refreshed: HashMap<String, Timestamp> = [old_kept, old_remote]
            .iter()
            .map(|list| (list.key.to_owned(), at("2026-12-01T00:00:00Z")))
            .collect();

        let order: Vec<&List> = in_run_order(lists(), &refreshed);

        let place = |list: &List| order.iter().position(|seen| seen.key == list.key).unwrap();
        assert_eq!(order.len(), lists().count());
        assert!(
            place(new_kept) < place(old_kept),
            "a new table before a known one"
        );
        assert!(
            place(old_kept) < place(new_remote),
            "built-in tables need no network"
        );
        assert!(
            place(new_remote) < place(old_remote),
            "a new source before the known ones"
        );
        let first_remote = order.iter().position(|list| !kept(list)).unwrap();
        assert!(order[first_remote..].iter().all(|list| !kept(list)));
    }

    #[test]
    fn the_fingerprint_covers_the_vizier_lists_too() {
        let built = Literature.built().unwrap();
        assert_eq!(
            built,
            fingerprint(lists()),
            "a VizieR list removed or changed must be seen"
        );
        let mut vizier = vizier::LISTS.clone();
        vizier[0].part = "start=Elsewhere";
        assert_ne!(fingerprint(LISTS.iter().chain(&vizier)), built);
    }

    #[test]
    fn an_sitl_segment_keeps_its_merit_status_and_reason() {
        let items = sitl_segments(SITL, "").unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].id, "900");
        assert_eq!(items[0].start, at("2015-05-06T01:45:25Z"));
        assert_eq!(items[0].stop, at("2015-05-06T02:35:25Z"));
        assert_eq!(items[0].attributes["fom"], json!(70.0));
        assert_eq!(items[0].attributes["status"], json!("COMPLETE+FINISHED"));
        assert_eq!(items[0].attributes["sitl"], json!("Russ Panneton"));
        assert_eq!(
            items[0].attributes["discussion"],
            json!("FPI.010 -- data segment 4")
        );
    }

    #[test]
    fn a_linkcat_event_is_the_magnetic_obstacle() {
        let items = linkcat(LINKCAT, "").unwrap();
        assert_eq!(items.len(), 4);
        let unknown = &items[3];
        assert_eq!(unknown.id, "ICME_MES_WINSLOW_20111216_01");
        assert_eq!(
            unknown.start, unknown.stop,
            "no magnetic obstacle times: the ICME's start"
        );
        let first = &items[0];
        assert_eq!(first.id, "ICME_VEX_SGOOD_20070525_01");
        assert_eq!(first.start, at("2007-05-25T03:35:00Z"));
        assert_eq!(first.stop, at("2007-05-25T19:59:00Z"));
        assert_eq!(first.attributes["target_name"], json!("VENUS"));
        assert_eq!(first.attributes["sc_heliodistance_au"], json!(0.7208));
        assert_eq!(
            first.attributes["sse_launch_time"],
            json!("2007-05-21T15:26:00Z")
        );
        assert!(
            !first
                .attributes
                .values()
                .any(|value| value == &json!("NaN"))
        );
    }

    const SHARP: &str = include_str!("../../tests/fixtures/relay/literature_sharp.csv");
    const IPSHOCKS: &str = include_str!("../../tests/fixtures/relay/literature_ipshocks.csv");
    const CLOUDS: &str = include_str!("../../tests/fixtures/relay/literature_hpe_clouds.txt");
    const WANG: &str = include_str!("../../tests/fixtures/relay/literature_hpe_wang.txt");
    const CARRINGTON: &str = include_str!("../../tests/fixtures/relay/literature_carrington.csv");

    #[test]
    fn sharp_shocks_split_by_spacecraft_and_skip_fill_values() {
        let mms = sharp_shocks(SHARP, "MMS").unwrap();
        assert_eq!(mms.len(), 2);
        let first = &mms[0];
        assert_eq!(
            first.start,
            Timestamp::from_unix_nanos(1_444_216_750_718_250_000).unwrap()
        );
        assert_eq!(first.start, first.stop, "a crossing");
        assert_eq!(first.attributes["direction"], json!("out"));
        assert!(
            !first.attributes.contains_key("bx_us"),
            "-1e30 is the fill value"
        );
        assert_eq!(first.attributes["by_us"], json!(10.293));
        assert!(first.attributes.contains_key("burst_start_time"));
        assert_eq!(sharp_shocks(SHARP, "THEMIS B").unwrap().len(), 1);
    }

    #[test]
    fn an_ipshocks_row_is_a_shock_with_its_parameters_named_after_their_units() {
        let items = ipshocks(IPSHOCKS, "").unwrap();
        assert_eq!(items.len(), 2);
        let first = &items[0];
        assert_eq!(first.start, at("2024-03-25T10:04:50Z"));
        assert_eq!(first.attributes["spacecraft"], json!("Wind"));
        assert_eq!(first.attributes["shock_type"], json!("FR"));
        assert_eq!(first.attributes["magnetic_field_upstream_nt"], json!(5.99));
        assert!(
            !first
                .attributes
                .values()
                .any(|value| value == &json!("NaN"))
        );
    }

    #[test]
    fn an_hpevent_list_names_its_columns_with_their_units() {
        let clouds = hpevent(CLOUDS, "").unwrap();
        assert_eq!(clouds.len(), 3);
        assert_eq!(clouds[0].start, at("1994-03-03T08:30:00Z"));
        assert_eq!(clouds[0].stop, at("1994-03-03T19:00:00Z"));
        assert_eq!(clouds[0].attributes["category"], json!("IMC"));
        assert_eq!(
            clouds[0].attributes["comments"],
            json!("Likely start earlier during data gap,")
        );
        let wang = hpevent(WANG, "").unwrap();
        assert_eq!(wang.len(), 3);
        assert_eq!(wang[0].start, wang[0].stop, "a crossing");
        assert_eq!(wang[0].attributes["sc_name"], json!("IMP3"));
        assert_eq!(wang[0].attributes["r_re"], json!(11.2039));
        assert_eq!(
            wang[0].attributes["lat_gsm_radians"],
            json!(1.1755200000000001)
        );
    }

    #[test]
    fn a_carrington_sighting_keeps_its_place() {
        let items = aurora_sightings(CARRINGTON, "").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].start, at("1859-09-02T23:10:52.8Z"));
        assert_eq!(items[0].attributes["observatory"], json!("Preston-England"));
        assert_eq!(items[0].attributes["geo_latitude_deg"], json!(53.77));
    }

    #[test]
    fn a_higeocat_cme_is_its_first_sighting_with_its_launch_times() {
        let items = higeocat(
            include_str!("../../tests/fixtures/relay/literature_higeocat.json"),
            "",
        )
        .unwrap();
        assert_eq!(items.len(), 2);
        let first = &items[0];
        assert_eq!(first.id, "HCME_A__20070419_01");
        assert_eq!(
            (first.start, first.stop),
            (at("2007-04-19T13:30:00Z"), at("2007-04-19T13:30:00Z"))
        );
        assert_eq!(first.attributes["sc"], json!("A"));
        assert_eq!(first.attributes["quality"], json!("good"));
        assert_eq!(first.attributes["sse_speed_km_s"], json!(389.0));
        assert_eq!(
            first.attributes["sse_launch_time"],
            json!("2007-04-19T06:50:00Z")
        );
        assert!(
            !first.attributes.contains_key("l_n"),
            "empty cells are left out"
        );
    }

    #[test]
    fn a_link_pattern_takes_digits_for_hashes_and_anything_for_stars() {
        assert!(linked("wi_####.html", "wi_2000.html"));
        assert!(!linked("wi_####.html", "wi_data.html"));
        assert!(linked("ACE####/year####.html", "ACE1998/year1998.html"));
        assert!(!linked("####/year####.html", "ACE1998/year1998.html"));
        assert!(linked("*_####.txt", "ampte_cce_1984.txt"));
        assert!(!linked("*_####.txt", "00readme.txt"));
    }

    #[test]
    fn a_cfa_shock_is_at_its_fractional_day_with_its_page() {
        let base = "https://lweb.cfa.harvard.edu/shocks/wi_data/";
        let items = cfa_shocks(
            include_str!("../../tests/fixtures/relay/literature_cfa_wind.html"),
            base,
        )
        .unwrap();
        assert_eq!(items.len(), 2);
        let first = &items[0];
        // Day 36.643385 of 2000: 5 February, 15:26:28.46.
        assert_eq!(first.start, at("2000-02-05T15:26:28.464Z"));
        assert_eq!(first.start, first.stop);
        assert_eq!(first.attributes["type"], json!("FF"));
        assert_eq!(first.attributes["x_gse_re"], json!(90.81));
        assert_eq!(
            first.attributes["page"],
            json!("https://lweb.cfa.harvard.edu/shocks/wi_data/00152/wi_00152.html")
        );
    }

    #[test]
    fn a_flux_rope_spans_its_time_range_and_splits_paired_cells() {
        let wind = flux_ropes(
            include_str!("../../tests/fixtures/relay/literature_fluxropes_wind.html"),
            "",
        )
        .unwrap();
        assert_eq!(wind.len(), 2);
        assert_eq!(wind[0].start, at("1996-01-01T02:01:00Z"));
        assert_eq!(wind[0].stop, at("1996-01-01T02:56:00Z"));
        assert_eq!(wind[0].attributes["duration_min"], json!(56.0));
        assert_eq!(wind[0].attributes["beta_p"], json!(1.01));
        assert!(!wind[0].attributes.contains_key("beta"), "nan is missing");
        assert_eq!(wind[0].attributes["theta_deg"], json!(60.0));
        assert_eq!(wind[0].attributes["phi_deg"], json!(340.0));
        assert_eq!(wind[0].attributes["vsw_km_s"], json!(388.0));
        let psp = flux_ropes(
            include_str!("../../tests/fixtures/relay/literature_fluxropes_psp.html"),
            "",
        )
        .unwrap();
        assert_eq!(psp[0].start, at("2024-01-01T00:13:32Z"));
        assert_eq!(psp[0].attributes["r_fit"], json!(0.0788));
        assert_eq!(psp[0].attributes["r_au"], json!(0.17));
    }

    #[test]
    fn a_bow_shock_record_is_cut_at_its_documented_widths() {
        let items = bow_shocks(
            include_str!("../../tests/fixtures/relay/literature_bowshocks.txt"),
            "",
        )
        .unwrap();
        assert_eq!(items.len(), 3);
        let cluster = &items[0];
        assert_eq!(cluster.start, at("2001-02-02T20:34:00Z"), "day 33 of 2001");
        assert_eq!(cluster.attributes["spacecraft"], json!("Cluster"));
        assert_eq!(cluster.attributes["minus_vx_gse_km_s"], json!(378.7));
        assert!(
            !cluster.attributes.contains_key("n_down_cm3"),
            "999.9 is a fill value"
        );
        let imp = &items[2];
        assert_eq!(imp.attributes["spacecraft"], json!("IMP 8"));
        assert_eq!(imp.attributes["time_span_min"], json!(6.0));
        assert_eq!(imp.attributes["sequence"], json!(4.0));
        assert_eq!(
            imp.attributes["transition"],
            json!("unresolved"),
            "code 2: the same domain on both sides"
        );
    }

    #[test]
    fn an_omni_magnetopause_record_keeps_the_hour_of_solar_wind_around_it() {
        let items = omni_magnetopause(
            include_str!("../../tests/fixtures/relay/literature_omni_magnetopause.txt"),
            "",
        )
        .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].start, at("1978-01-02T03:10:00Z"));
        assert_eq!(items[0].attributes["spacecraft"], json!("ISEE"));
        assert_eq!(items[0].attributes["x_gse_re"], json!(3.9));
        assert_eq!(items[0].attributes["imf_cone_deg"], json!(65.0));
        assert!(
            !items[0].attributes.contains_key("flow_speed_km_s"),
            "9999.9 is a fill value"
        );
    }

    #[test]
    fn a_stereo_sir_takes_the_names_its_header_miscounts() {
        let sirs = include_str!("../../tests/fixtures/relay/literature_stereo_sirs.txt");
        let list = LISTS.iter().find(|list| list.key == "stereo-sirs").unwrap();
        let items = hpevent(sirs, list.part).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].start, at("2007-02-25T17:40:00Z"));
        assert_eq!(items[0].stop, at("2007-03-01T01:10:00Z"));
        assert_eq!(items[0].attributes["stereo"], json!("A"));
        assert_eq!(items[0].attributes["vmax_km_s"], json!(693));
        assert_eq!(
            items[0].attributes["ptmax_time"],
            json!("2007-02-26T02:15:00.000Z")
        );
    }

    #[test]
    fn the_lists_vincent_sent_read_whole_from_their_kept_tables() {
        let count = |key: &str| {
            let list = LISTS.iter().find(|list| list.key == key).unwrap();
            let Files::Kept(text) = list.files else {
                panic!("{key} is not kept")
            };
            (list.read)(text, list.part).unwrap()
        };
        let storms = count("intense-storms-ji");
        assert_eq!(storms.len(), 63);
        assert_eq!(storms[0].attributes["dst_min_nt"], json!(-100.0));
        assert_eq!(storms[0].attributes["structure"], json!("nonMC"));
        let mirror = count("solo-mirror-mode-storms");
        assert_eq!(mirror.len(), 25);
        assert_eq!(mirror[0].start, mirror[0].stop);
        assert_eq!(mirror[7].attributes["mm_type"], json!("1, 2"));
        assert_eq!(mirror[24].attributes["speed_km_s"], json!(286.0));
        let crossings = count("psp-hcs-crossings");
        assert_eq!(crossings.len(), 39);
        assert_eq!(crossings[30].stop, at("2024-06-30T00:42:00Z"));
        assert_eq!(crossings[30].attributes["jet"], json!("inward"));
        assert_eq!(count("psp-hcs-partial-crossings").len(), 29);
        assert_eq!(count("psp-hcs-side-jets").len(), 4);
        let exhausts = count("solo-reconnection-exhausts");
        assert_eq!(exhausts.len(), 146);
        let visual: Vec<_> = exhausts
            .iter()
            .filter(|item| item.attributes["found_by"] == json!("visual inspection"))
            .collect();
        assert_eq!(visual.len(), 13);
        assert_eq!(visual[0].start, at("2020-07-14T12:01:35Z"));
        assert_eq!(exhausts[145].stop, at("2020-08-12T09:11:16Z"));
        let saturn = count("cassini-long-standing-reconnection");
        assert_eq!(saturn.len(), 17);
        assert_eq!(saturn[14].start, at("2006-03-02T07:00:00Z"));
        assert_eq!(saturn[14].stop, at("2006-03-07T12:00:00Z"), "125 h later");
        assert_eq!(saturn[14].attributes["reconnection_sites"], json!(19.0));
        assert_eq!(saturn[14].attributes["sector"], json!("periodical"));
    }

    #[test]
    fn an_icme_of_the_multi_catalogue_names_the_catalogue_it_came_from() {
        let items = icme_multicatalog(ICME_MULTI, "").unwrap();
        assert_eq!(items.len(), 3);
        let first = &items[0];
        assert_eq!(first.id, "2022-09-30T04:50:00Z|Wind|cat_1");
        assert_eq!(first.start, at("2022-09-30T04:50:00Z"));
        assert_eq!(first.stop, at("2022-10-01T14:04:00Z"));
        assert_eq!(first.attributes["mo_start"], json!("2022-09-30T08:28:00Z"));
        assert_eq!(first.attributes["spacecraft"], json!("Wind"));
        assert_eq!(first.attributes["sheath"], json!("yes"));
        assert_eq!(first.attributes["r_km"], json!(148950000.0));
        assert_eq!(
            first.attributes["source"],
            json!("Möstl et al. (2020), doi:10.3847/1538-4357/abb9a1")
        );
        assert!(!first.attributes.contains_key("v_aver_downS_48"));
        assert_eq!(items[1].attributes["spacecraft"], json!("Helios"));
        assert_eq!(items[2].attributes["spacecraft"], json!("Solar Orbiter"));
        assert_eq!(items[2].attributes["sheath"], json!("no"));
    }

    #[test]
    fn a_llamaice_cme_runs_from_its_first_to_its_last_boundary() {
        let items = llamaice(&format!("{LLAMAICE}{FILE_BREAK}{LLAMAICE_SOURCES}"), "").unwrap();
        assert_eq!(items.len(), 3);
        let first = &items[0];
        assert_eq!(first.attributes["bounds_from"], json!("LLAMAICE"));
        assert_eq!(
            first.attributes["catalogues"],
            json!("DREAMS, Jian, Lepping, Wind")
        );
        assert_eq!(first.id, "1");
        assert_eq!(first.start, at("1995-02-07T18:48:00Z"));
        assert_eq!(first.stop, at("1995-02-09T01:50:00Z"));
        assert_eq!(first.attributes["llamaice_event"], json!(1.0));
        assert_eq!(
            first.attributes["ejecta_start"],
            json!("1995-02-08T03:21:00Z")
        );
        assert_eq!(
            first.attributes["ejecta_end"],
            json!("1995-02-08T21:00:00Z")
        );
        assert_eq!(first.attributes["interacts_with"], json!(2.0));
        assert!(!first.attributes.contains_key("front_mixed_start"));
        assert!(!first.attributes.contains_key("hss"));
        assert!(
            first.attributes["comment"]
                .as_str()
                .unwrap()
                .starts_with("Y. M2")
        );
        assert_eq!(items[1].attributes["llamaice_event"], json!(3.0));
    }

    #[test]
    fn a_cme_the_llamaice_team_did_not_bound_spans_what_the_catalogues_said() {
        let items = llamaice(&format!("{LLAMAICE}{FILE_BREAK}{LLAMAICE_SOURCES}"), "").unwrap();
        let doubted = &items[2];
        assert_eq!(doubted.id, "16");
        assert_eq!(doubted.start, at("1995-10-24T07:45:00Z"));
        assert_eq!(doubted.stop, at("1995-10-25T08:04:00Z"));
        assert_eq!(doubted.attributes["bounds_from"], json!("catalogues"));
        assert_eq!(doubted.attributes["catalogues"], json!("Jian"));
        assert!(!doubted.attributes.contains_key("ejecta_start"));
        assert!(
            doubted.attributes["comment"]
                .as_str()
                .unwrap()
                .starts_with("PN.")
        );
    }

    #[test]
    fn a_catalogue_llamaice_collates_keeps_each_of_its_icmes_once() {
        let rc = llamaice_source(LLAMAICE_SOURCES, "RC").unwrap();
        assert_eq!(
            rc.len(),
            1,
            "an ICME matched to three LLAMAICE times stays once"
        );
        assert_eq!(rc[0].start, at("2002-03-23T11:37:00Z"));
        assert_eq!(rc[0].stop, at("2002-03-25T20:00:00Z"));
        assert_eq!(rc[0].attributes["llamaice_event"], json!(266.0));
        assert_eq!(
            rc[0].attributes["ejecta_start"],
            json!("2002-03-24T12:00:00Z")
        );
        assert_eq!(rc[0].attributes["cme_time"], json!("2002-03-20T17:06:00Z"));
        let jian = llamaice_source(LLAMAICE_SOURCES, "Jian").unwrap();
        assert_eq!(jian.len(), 2);
        assert_eq!(
            jian[0].start,
            at("1995-02-08T03:10:00Z"),
            "no sheath: the ejecta"
        );
        assert!(!jian[0].attributes.contains_key("sheath_start"));
        assert!(!jian[0].attributes.contains_key("cme_time"));
        assert_eq!(llamaice_source(LLAMAICE_SOURCES, "Wind").unwrap().len(), 2);
        assert!(
            llamaice_source(LLAMAICE_SOURCES, "CDAW")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn soda_shocks_are_moments_of_one_spacecraft_with_their_mach_numbers() {
        const SODA: &str = include_str!("../../tests/fixtures/relay/literature_soda.json");
        let psp = soda_shocks(SODA, "PSP").unwrap();
        assert_eq!(psp.len(), 1);
        assert_eq!(psp[0].id, "PSP_20181107_0750_8f");
        assert_eq!(psp[0].start, at("2018-11-07T07:50:19Z"));
        assert_eq!(psp[0].stop, psp[0].start);
        assert_eq!(psp[0].attributes["type"], json!("SR"));
        assert_eq!(psp[0].attributes["mach_alfven"], json!(0.67));
        assert_eq!(psp[0].attributes["mach_magnetosonic"], json!(0.45));
        assert_eq!(psp[0].attributes["distance_rs"], json!(36.7));
        let solo = soda_shocks(SODA, "SLO").unwrap();
        assert_eq!(solo.len(), 1);
        assert!(
            !solo[0].attributes.contains_key("mach_alfven"),
            "blank is no value"
        );
        let stereo = soda_shocks(SODA, "STA").unwrap();
        assert_eq!(stereo.len(), 2);
        let estimated = &stereo[1].attributes;
        assert!(
            estimated["mach_alfven"].is_number(),
            "the star is not part of the number"
        );
        assert_eq!(estimated["mach_alfven_estimated"], json!(true));
        assert!(!stereo[0].attributes.contains_key("mach_alfven_estimated"));
    }

    #[test]
    fn lassos_icmes_run_from_the_icme_start_to_its_end_and_a_zero_speed_is_none() {
        const LASSOS: &str =
            include_str!("../../tests/fixtures/relay/literature_lassos_messenger.json");
        let icmes = lassos_icmes(LASSOS, "").unwrap();
        assert_eq!(icmes.len(), 3);
        assert_eq!(icmes[0].id, "2007-05-04T13:34:00.000Z");
        assert_eq!(icmes[0].start, at("2007-05-04T13:34:00Z"));
        assert_eq!(icmes[0].stop, at("2007-05-06T00:57:00Z"));
        assert_eq!(
            icmes[0].attributes["mo_start"],
            json!("2007-05-04T20:57:00Z")
        );
        assert_eq!(icmes[0].attributes["mo_class"], json!("Fr"));
        assert_eq!(icmes[0].attributes["distance_au"], json!(0.57));
        assert_eq!(icmes[0].attributes["shock"], json!(false));
        assert!(!icmes[0].attributes.contains_key("mo_mean_speed_km_s"));
        assert!(!icmes[1].attributes.contains_key("mo_class"));

        const PARKER: &str =
            include_str!("../../tests/fixtures/relay/literature_lassos_parker.json");
        let parker = lassos_icmes(PARKER, "").unwrap();
        assert_ne!(parker[0].id, parker[2].id, "two ICMEs both named -");
    }

    #[test]
    fn the_kept_tables_of_the_november_batch_read_whole() {
        let read = |text| kept_table(text, "").unwrap();
        let counts = [
            (include_str!("data/persson_2023_venus_bow_shock.csv"), 5218),
            (
                include_str!("data/persson_2023_venus_ion_composition_boundary.csv"),
                2941,
            ),
            (
                include_str!("data/simon_wedlund_2022_mars_bow_shock.csv"),
                20107,
            ),
            (
                include_str!("data/koller_2025_themis_magnetosheath.csv"),
                38212,
            ),
            (
                include_str!("data/koller_2025_themis_jets_plaschke.csv"),
                10478,
            ),
            (
                include_str!("data/koller_2025_themis_jets_archer.csv"),
                14083,
            ),
            (
                include_str!("data/koller_2025_themis_jets_koller.csv"),
                9296,
            ),
            (include_str!("data/koller_2025_omni_sir_hss.csv"), 1022),
            (
                include_str!("data/martinovic_2021_psp_switchbacks.csv"),
                1074,
            ),
            (include_str!("data/papaioannou_2025_sep_30mev.csv"), 387),
            (include_str!("data/rotti_2022_gsep.csv"), 433),
            (include_str!("data/winslow_2015_mercury_icmes.csv"), 61),
            (include_str!("data/inglis_2024_rbspb_emic.csv"), 2678),
            (include_str!("data/remya_2024_rbsp_emic.csv"), 2480),
            (include_str!("data/hfc_type_iii_wind.csv"), 69117),
            (include_str!("data/hfc_type_iii_stereo_a.csv"), 12322),
            (include_str!("data/hfc_type_iii_stereo_b.csv"), 9406),
            (include_str!("data/allen_2021_psp_sirs.csv"), 11),
            (include_str!("data/allen_2021_stereo_a_sirs.csv"), 11),
            (include_str!("data/allen_2021_l1_sirs.csv"), 12),
            (
                include_str!("data/frey_2004_image_substorm_onsets.csv"),
                2437,
            ),
        ];
        for (text, count) in counts {
            assert_eq!(read(text).len(), count);
        }
        let emic = read(include_str!("data/inglis_2024_rbspb_emic.csv"));
        assert_eq!(
            emic[0].start,
            at("2013-01-14T04:46:24Z"),
            "the UT column, not the unix one 5 h ahead"
        );
        let mercury = read(include_str!("data/winslow_2015_mercury_icmes.csv"));
        assert_eq!(mercury[0].start, at("2011-05-19T11:50:02.005Z"));
        assert_eq!(mercury[0].attributes["source_uncertain"], json!("false"));
        let psp = read(include_str!("data/allen_2021_psp_sirs.csv"));
        assert_eq!(
            psp[1].attributes["max_pressure_time"],
            json!("2018-11-14T23:56:30Z")
        );
        assert!(!psp[0].attributes.contains_key("max_pressure_time"));
        let lists_of_batch = LISTS
            .iter()
            .filter(|list| matches!(list.files, Files::Kept(text) if counts.iter().any(|(kept, _)| *kept == text)))
            .count();
        assert_eq!(lists_of_batch, counts.len(), "every table has its list");
    }

    /// The events of the kept list `key`, read as the relay reads them.
    fn kept_events(key: &str) -> Vec<Item> {
        let list = LISTS.iter().find(|list| list.key == key).unwrap();
        let Files::Kept(table) = list.files else {
            panic!("{key} is not kept");
        };
        (list.read)(table, list.part).unwrap()
    }

    fn starting_at<'a>(items: &'a [Item], start: &str) -> &'a Item {
        items
            .iter()
            .find(|item| item.start == at(start))
            .unwrap_or_else(|| panic!("no event at {start}"))
    }

    #[test]
    fn a_geotail_bbf_keeps_its_zero_epoch_and_its_zero_length() {
        let bbfs = geotail_bbfs(
            include_str!("../../tests/fixtures/relay/geotail_bbfs.csv"),
            "",
        )
        .unwrap();
        assert_eq!(bbfs.len(), 4);
        assert_eq!(bbfs[0].start, at("1994-02-16T06:20:39.028Z"));
        assert_eq!(bbfs[0].stop, at("1994-02-16T06:23:38.835Z"));
        let single = &bbfs[2];
        assert_eq!(single.start, single.stop, "kept as printed");
        assert_eq!(
            single.attributes["zero_epoch_time"],
            json!("1995-02-18T15:04:26.515Z")
        );
        assert!(
            at(bbfs[3].attributes["zero_epoch_time"].as_str().unwrap()) > bbfs[3].start,
            "the zero epoch can follow the start"
        );
        assert!(geotail_bbfs("start_time,end_time,zero_epoch_time\nx,y,z\n", "").is_err());
    }

    #[test]
    fn the_kept_tables_of_the_november_30_requests_match_their_papers() {
        let read = |text| kept_table(text, "").unwrap();

        let feng = read(include_str!("data/feng_2025_themis_bbfs.csv"));
        assert_eq!(feng.len(), 3207);
        let example = starting_at(&feng, "2008-03-07T05:49:59Z");
        assert_eq!(
            example.stop,
            at("2008-03-07T06:01:59Z"),
            "the supplement's example"
        );
        assert_eq!(example.attributes["probe"], json!("E"));
        assert_eq!(example.attributes["sequence"], json!(437.0));

        let zeng = read(include_str!("data/zeng_2020_mms_duskside_oxygen.csv"));
        assert_eq!(zeng.len(), 57);
        let expansion = zeng
            .iter()
            .filter(|item| item.attributes["phase"] == json!("expansion"))
            .count();
        assert_eq!(expansion, 26);
        let case = starting_at(&zeng, "2015-10-03T15:30:00Z");
        assert_eq!(case.stop, at("2015-10-03T15:35:00Z"));
        assert_eq!(
            case.attributes["x_gsm_re"],
            json!(5.831),
            "the paper's MMS4 position"
        );
        assert_eq!(case.attributes["h_flux_1kev"], json!(29640.56));
        assert_eq!(case.attributes["phase"], json!("recovery"));

        let flows = read(include_str!("data/li_2021_themis_fast_flows.csv"));
        assert_eq!(flows.len(), 9570);
        let first = starting_at(&flows, "2010-03-17T04:12:38Z");
        assert_eq!(first.stop, at("2010-03-17T04:16:37Z"), "4 min in the paper");
        assert_eq!(first.attributes["probe"], json!("A"));
        assert_eq!(first.attributes["bz_int_nt_s"], json!(673.0));
        assert_eq!(first.attributes["ey_int_mv_m_s"], json!(729.0));
        let second = starting_at(&flows, "2010-03-17T04:58:05Z");
        assert_eq!(
            second.stop,
            at("2010-03-17T05:10:39Z"),
            "12.6 min in the paper"
        );

        let onsets = read(include_str!("data/li_2021_mpb_substorm_onsets.csv"));
        assert_eq!(onsets.len(), 57635);
        let onset = starting_at(&onsets, "2010-03-17T05:03:11Z");
        assert_eq!(onset.stop, at("2010-03-17T05:44:48Z"));
        assert_eq!(onset.attributes["peak_time"], json!("2010-03-17T05:21:00Z"));
        assert_eq!(onset.attributes["mpb_peak_nt2"], json!(302.69));
    }

    #[test]
    fn a_pdbm_cme_runs_from_its_first_lasco_sighting_to_its_arrival_at_l1() {
        let cmes = pdbm_cmes(include_str!("../../tests/fixtures/relay/pdbm_cmes.csv"), "").unwrap();
        assert_eq!(cmes.len(), 3, "the empty last row is no CME");
        let first = &cmes[0];
        assert_eq!(first.start, at("1997-01-06T16:23:38Z"));
        assert_eq!(first.stop, at("1997-01-10T04:00:00Z"));
        assert_eq!(
            first.attributes["LASCO_Date"],
            json!("1997-01-06T15:10:42Z")
        );
        assert_eq!(
            first.attributes["Start_Date"],
            json!("1997-01-07T08:35:05.6Z")
        );
        assert!(
            !first.attributes.contains_key("LASCO_pa"),
            "-9999 is no value"
        );
        assert_eq!(first.attributes["Theta_source"], json!(25.21014298570143));
        assert_eq!(first.attributes["Fitting(AR)"], json!("Bad_Fit"));
        assert!(!cmes[2].attributes.contains_key("Mass"));
    }

    #[test]
    fn a_nair_substorm_runs_from_its_growth_start_to_its_onset() {
        let substorms = nair_substorms(
            include_str!("../../tests/fixtures/relay/nair_substorms.csv"),
            "",
        )
        .unwrap();
        assert_eq!(substorms.len(), 3);
        assert_eq!(substorms[0].start, at("2010-01-04T05:24:00Z"), "day first");
        assert_eq!(substorms[0].stop, at("2010-01-04T06:10:00Z"));
        let overnight = &substorms[2];
        assert_eq!(overnight.start, at("2010-01-12T23:06:00Z"));
        assert_eq!(overnight.stop, at("2010-01-13T00:13:00Z"));
        assert_eq!(overnight.attributes["growth_min"], json!(67.0));
        assert!(nair_substorms("a,b,c,d,e,f\n31-02-2010,1,2,31-02-2010,3,4\n", "").is_err());
    }

    #[test]
    fn a_sophie_phase_lasts_until_the_next_one_starts() {
        let phases = sophie(
            include_str!("../../tests/fixtures/relay/sophie_ept80.csv"),
            "",
        )
        .unwrap();
        assert_eq!(phases.len(), 11, "the file repeats two rows of 2022-07-07");
        assert!(phases.iter().all(|phase| phase.stop >= phase.start));
        let expansion = &phases[0];
        assert_eq!(expansion.start, at("1990-01-01T05:00:00Z"));
        assert_eq!(expansion.stop, at("1990-01-01T05:18:00Z"));
        assert_eq!(expansion.attributes["phase"], json!("expansion"));
        assert_eq!(expansion.attributes["smu_flag"], json!(false));
        assert_eq!(expansion.attributes["mlt_h"], json!(7.0));
        assert_eq!(expansion.attributes["mlat_deg"], json!(71.0));
        assert_eq!(expansion.attributes["sml_change_nt"], json!(-199.0));
        assert_eq!(expansion.attributes["sml_end_nt"], json!(-302.0));
        assert_eq!(phases[2].attributes["phase"], json!("growth"));
        assert_eq!(phases[3].attributes["smu_flag"], json!(true));
        let overflow = starting_at(&phases, "2022-07-06T23:51:00Z");
        assert!(
            !overflow.attributes.contains_key("sml_change_nt"),
            "******* is no value"
        );
        assert_eq!(overflow.stop, at("2022-07-07T00:15:00Z"));
        let last = &phases[10];
        assert_eq!(last.attributes["phase"], json!("recovery"));
        assert_eq!(last.start, last.stop, "nothing follows the last phase");
    }

    #[test]
    fn sophie_m_phases_are_named_as_the_data_show_them() {
        let phases = sophie_m(include_str!("../../tests/fixtures/relay/sophie_m.dat"), "").unwrap();
        assert_eq!(phases.len(), 12);
        let names: Vec<_> = phases[..4]
            .iter()
            .map(|phase| phase.attributes["phase"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["expansion", "recovery", "growth", "expansion"]);
        assert_eq!(phases[0].start, at("2010-01-03T04:00:00Z"));
        assert_eq!(phases[0].stop, at("2010-01-03T04:06:00Z"));
        let quiet = phases
            .iter()
            .find(|phase| phase.attributes["phase"] == json!("quiet"))
            .unwrap();
        assert_eq!(quiet.start, at("2010-01-03T11:51:00Z"));
        assert_eq!(quiet.start, quiet.stop, "growth starts the same minute");
        assert!(sophie_m("2010 1 3 4 0 9 0\n", "").is_err());
    }

    #[test]
    fn a_refined_crossing_is_a_moment_with_its_probe_and_direction() {
        let crossings = refined_crossings(
            include_str!("../../tests/fixtures/relay/refined_mpcs.txt"),
            "",
        )
        .unwrap();
        assert_eq!(crossings.len(), 4);
        let first = &crossings[0];
        assert_eq!(first.start, at("2003-04-01T06:27:00Z"));
        assert_eq!(first.start, first.stop);
        assert_eq!(first.attributes["probe"], json!("Cluster 1"));
        assert_eq!(
            first.attributes["direction"],
            json!("magnetosphere to magnetosheath")
        );
        assert_eq!(first.attributes["group"], json!(1.0));
        assert_eq!(first.attributes["r_sc_re"], json!(13.974));
        assert_eq!(crossings[3].attributes["probe"], json!("Cluster 3"));
        assert_ne!(crossings[2].id, crossings[3].id, "two probes, same minute");
    }

    #[test]
    fn the_auroral_beads_are_data_set_s1() {
        let beads = kept_table(include_str!("data/ledvina_2026_auroral_beads.csv"), "").unwrap();
        assert_eq!(beads.len(), 216);
        let count = |column: &str, value: &str| {
            beads
                .iter()
                .filter(|bead| bead.attributes[column] == json!(value))
                .count()
        };
        assert_eq!(
            [
                count("event_type", "substorm"),
                count("event_type", "pseudobreakup"),
                count("event_type", "PBI")
            ],
            [161, 32, 23]
        );
        assert_eq!(count("propagation_direction", "bidirectional"), 50);
        let first = starting_at(&beads, "2007-03-11T05:00:03Z");
        assert_eq!(first.stop, at("2007-03-11T05:01:18Z"));
        assert_eq!(first.attributes["station"], json!("SNKQ"));
        assert_eq!(first.attributes["duration_s"], json!(75.0));
        let bidirectional = beads
            .iter()
            .find(|bead| bead.attributes["propagation_direction"] == json!("bidirectional"))
            .unwrap();
        assert!(
            !bidirectional.attributes.contains_key("wavelength_km"),
            "NaN is no value"
        );
    }

    #[test]
    fn the_substorm_onset_waves_are_data_set_s1_once_each() {
        let onsets = kept_table(
            include_str!("data/nishimura_2016_substorm_onset_waves.csv"),
            "",
        )
        .unwrap();
        assert_eq!(onsets.len(), 112, "the PDF repeats three rows");
        let count = |direction: &str| {
            onsets
                .iter()
                .filter(|onset| onset.attributes["direction"] == json!(direction))
                .count()
        };
        assert_eq!(
            [count("westward"), count("bidirectional"), count("eastward")],
            [26, 38, 48],
            "Table 1 of the paper"
        );
        let early = onsets
            .iter()
            .filter(|onset| onset.attributes.contains_key("wave_start"))
            .count();
        assert_eq!(early, 6, "waves before the initial brightening");
        let first = starting_at(&onsets, "2006-01-21T09:31:54Z");
        assert_eq!(first.stop, at("2006-01-21T09:33:09Z"));
        assert_eq!(first.attributes["station"], json!("FYKN"));
        assert_eq!(first.attributes["delta_al_nt"], json!(-258.0));
        let limited = starting_at(&onsets, "2007-10-14T10:49:24Z");
        assert_eq!(limited.start, limited.stop, "no poleward expansion time");
        assert_eq!(
            limited.attributes["poleward_expansion"],
            json!("out of the field of view")
        );
    }

    #[test]
    fn the_foreshock_events_are_the_data_behind_figure_4_but_mercury() {
        let planets = [
            (
                include_str!("data/burkholder_2025_foreshock_earth.csv"),
                254,
                "MMS",
            ),
            (
                include_str!("data/burkholder_2025_foreshock_mars.csv"),
                103,
                "MAVEN",
            ),
            (
                include_str!("data/burkholder_2025_foreshock_saturn.csv"),
                59,
                "Cassini",
            ),
        ];
        for (text, count, spacecraft) in planets {
            let events = kept_table(text, "").unwrap();
            assert_eq!(events.len(), count, "{spacecraft}");
            assert!(events.iter().all(|event| event.start < event.stop));
            assert!(
                events
                    .iter()
                    .all(|event| event.attributes["spacecraft"] == json!(spacecraft))
            );
        }
        let saturn = kept_table(
            include_str!("data/burkholder_2025_foreshock_saturn.csv"),
            "",
        )
        .unwrap();
        let first = starting_at(&saturn, "2004-11-06T22:26:00Z");
        assert_eq!(
            first.stop,
            at("2004-11-06T22:54:00Z"),
            "seconds repeat the minutes"
        );
        assert_eq!(first.attributes["mach_alfven"], json!(27.02));
    }

    #[test]
    fn the_wind_exhausts_are_table_s1_with_their_cross_references() {
        let exhausts = kept_table(include_str!("data/mistry_2017_wind_exhausts.csv"), "").unwrap();
        assert_eq!(exhausts.len(), 188);
        let seconds: Vec<f64> = exhausts
            .iter()
            .map(|exhaust| {
                (exhaust.stop.unix_millis() - exhaust.start.unix_millis()) as f64 / 1000.0
            })
            .collect();
        let shortest = seconds.iter().cloned().fold(f64::INFINITY, f64::min);
        let longest = seconds.iter().cloned().fold(0.0, f64::max);
        assert_eq!([shortest, longest], [3.7, 1609.5], "Figure 1a of the paper");
        let over_midnight = starting_at(&exhausts, "2002-03-28T23:56:03.9Z");
        assert_eq!(
            over_midnight.attributes["inflow_2_stop"],
            json!("2002-03-29T00:03:27Z")
        );
        let sixty = starting_at(&exhausts, "1997-11-23T12:52:22.9Z");
        assert_eq!(
            sixty.attributes["inflow_1_stop"],
            json!("1997-11-23T12:51:00Z")
        );
        assert_eq!(sixty.attributes["phan_2009_event"], json!(2.0));
        let linked = |name: &str| {
            exhausts
                .iter()
                .filter(|exhaust| exhaust.attributes.contains_key(name))
                .count()
        };
        assert_eq!(
            [linked("phan_2009_event"), linked("eriksson_start")],
            [46, 5]
        );
    }

    #[test]
    fn the_extended_xlines_are_table_s1() {
        let events = kept_table(include_str!("data/phan_2009_extended_xlines.csv"), "").unwrap();
        assert_eq!(events.len(), 51);
        let last = starting_at(&events, "2005-01-11T02:24:56Z");
        assert_eq!(last.attributes["event"], json!(51.0));
        assert!(
            !last.attributes.contains_key("xline_min_length_re"),
            "ACE saw no exhaust"
        );
        let first = starting_at(&events, "1997-11-16T16:42:48Z");
        assert_eq!(first.attributes["ace_time"], json!("1997-11-16T16:25:42Z"));
        assert_eq!(first.attributes["regime"], json!("ICME"));
        let gosling = events
            .iter()
            .filter(|event| event.attributes.contains_key("gosling_ace_start"))
            .count();
        assert_eq!(gosling, 44);
    }

    #[test]
    fn the_themis_bow_shock_crossings_are_table_s1() {
        let crossings = kept_table(
            include_str!("data/liu_2026_themis_bow_shock_crossings.csv"),
            "",
        )
        .unwrap();
        assert_eq!(crossings.len(), 59);
        assert!(
            crossings
                .iter()
                .all(|crossing| crossing.start == crossing.stop)
        );
        let count = |probe: &str| {
            crossings
                .iter()
                .filter(|crossing| crossing.attributes["spacecraft"] == json!(probe))
                .count()
        };
        assert_eq!(
            [count("THEMIS-A"), count("THEMIS-D"), count("THEMIS-E")],
            [19, 21, 19]
        );
        let first = starting_at(&crossings, "2016-06-14T20:33:00Z");
        assert_eq!(first.attributes["event_id"], json!(1.0));
        let last = starting_at(&crossings, "2019-12-02T00:45:00Z");
        assert_eq!(last.attributes["event_id"], json!(59.0));
        assert_eq!(last.attributes["spacecraft"], json!("THEMIS-E"));
    }

    #[test]
    fn the_themis_magnetopause_events_are_supplementary_data_1() {
        let events = kept_table(
            include_str!("data/kavosi_2015_themis_magnetopause_kh.csv"),
            "",
        )
        .unwrap();
        assert_eq!(events.len(), 2097);
        assert!(events.iter().all(|event| event.start < event.stop));
        let kind = |kind: &str| {
            events
                .iter()
                .filter(|event| event.attributes["wave_kind"] == json!(kind))
                .count()
        };
        assert_eq!([kind("KH"), kind("MPC")], [337, 1760]);
        let first = starting_at(&events, "2007-10-18T01:30:00Z");
        assert_eq!(first.stop, at("2007-10-18T01:45:00Z"));
        assert_eq!(first.attributes["probes"], json!("A"));
        let to_midnight = starting_at(&events, "2007-10-24T23:30:00Z");
        assert_eq!(
            to_midnight.stop,
            at("2007-10-25T00:00:00Z"),
            "2400 ends the day"
        );
        let tidied = starting_at(&events, "2012-02-03T19:15:00Z");
        assert_eq!(tidied.attributes["probes"], json!("A,D,E"), "written A,ED");
    }

    #[test]
    fn the_kelvin_helmholtz_vortices_are_table_3() {
        let events = kept_table(include_str!("data/hwang_2022_khv_fac.csv"), "").unwrap();
        assert_eq!(events.len(), 10);
        assert!(events.iter().all(|event| event.start == event.stop));
        let count = |key: &str, value: &str| {
            events
                .iter()
                .filter(|event| event.attributes[key] == json!(value))
                .count()
        };
        assert_eq!([count("flank", "dusk"), count("flank", "dawn")], [5, 5]);
        assert_eq!(count("spacecraft", "Cluster"), 2);
        let first = starting_at(&events, "2001-11-20T12:43:00Z");
        assert_eq!(first.attributes["spacecraft"], json!("Cluster"));
        assert_eq!(first.attributes["fac_direction"], json!("upward"));
        let mms = starting_at(&events, "2015-10-01T18:00:00Z");
        assert_eq!(
            mms.attributes["gmag_fac_a"],
            json!("16000-32000"),
            "a range stays text"
        );
    }

    #[test]
    fn the_mms_jets_are_the_whole_zenodo_database_with_the_papers_marked() {
        let events = kept_table(include_str!("data/richard_2022_mms_bbf_df.csv"), "").unwrap();
        assert_eq!(events.len(), 3837);
        assert!(events.iter().all(|event| event.start < event.stop));
        let is = |event: &&Item, key: &str, value: &str| event.attributes[key] == json!(value);
        let paper: Vec<&Item> = events
            .iter()
            .filter(|event| is(event, "in_paper", "yes"))
            .collect();
        assert_eq!(paper.len(), 2394);
        let earthward = paper
            .iter()
            .filter(|event| is(event, "direction", "earthward"));
        assert_eq!(earthward.count(), 2135);
        let at_least = |speed: f64| {
            paper
                .iter()
                .filter(|event| event.attributes["vx_km_s"].as_f64().unwrap().abs() >= speed)
                .count()
        };
        assert_eq!(
            [at_least(400.0), at_least(500.0)],
            [1796, 1175],
            "the paper's counts"
        );
        let fronts: Vec<&Item> = events
            .iter()
            .filter(|event| is(event, "solitary_df", "yes"))
            .collect();
        assert_eq!(fronts.len(), 250);
        assert!(fronts.iter().all(|event| is(event, "in_paper", "yes")));
        let first = starting_at(&events, "2017-05-19T03:06:34.467Z");
        assert_eq!(
            first.attributes["df_time"],
            json!("2017-05-19T03:06:44.458Z")
        );
    }

    #[test]
    fn the_mms_dipolarization_fronts_are_table_s1() {
        let events = kept_table(include_str!("data/wang_2022_mms_df_hall.csv"), "").unwrap();
        assert_eq!(events.len(), 70);
        assert!(events.iter().all(|event| event.start == event.stop));
        let number = |event: &Item| event.attributes["event"].as_f64();
        assert_eq!(
            number(starting_at(&events, "2017-05-22T08:23:52.1Z")),
            Some(1.0)
        );
        assert_eq!(
            number(starting_at(&events, "2018-09-16T21:44:08Z")),
            Some(70.0)
        );
    }

    #[test]
    fn the_helios_exhausts_are_table_1() {
        let events = kept_table(include_str!("data/tilquin_2020_helios_exhausts.csv"), "").unwrap();
        assert_eq!(events.len(), 88);
        assert!(events.iter().all(|event| event.start == event.stop));
        let count = |key: &str, value: &str| {
            events
                .iter()
                .filter(|event| event.attributes[key] == json!(value))
                .count()
        };
        assert_eq!(
            [
                count("spacecraft", "Helios 1"),
                count("spacecraft", "Helios 2")
            ],
            [42, 46]
        );
        assert_eq!(count("gosling_2006", "yes"), 11);
        let first = starting_at(&events, "1974-12-15T08:32:00Z");
        assert_eq!(first.attributes["spacecraft"], json!("Helios 1"));
    }

    #[test]
    fn the_cluster_dipolarizations_are_supplementary_tables_1_and_3() {
        let events = kept_table(
            include_str!("data/kozak_2023_cluster_dipolarizations.csv"),
            "",
        )
        .unwrap();
        assert_eq!(events.len(), 44, "11 dipolarizations, 4 spacecraft each");
        assert!(events.iter().all(|event| event.start == event.stop));
        for spacecraft in ["C1", "C2", "C3", "C4"] {
            let seen = events
                .iter()
                .filter(|event| event.attributes["spacecraft"] == json!(spacecraft));
            assert_eq!(seen.count(), 11, "{spacecraft}");
        }
        let unmeasured = events
            .iter()
            .filter(|event| event.attributes["ions_measured"] == json!("none"));
        assert_eq!(unmeasured.count(), 14);
        let c1 = starting_at(&events, "2014-08-12T20:33:07Z");
        assert_eq!(c1.attributes["spacecraft"], json!("C1"));
        assert_eq!(c1.attributes["ions_measured"], json!("none"));
    }

    #[test]
    fn the_cluster_injections_of_2014_09_11_are_supplementary_table_2() {
        let events = kept_table(
            include_str!("data/kozak_2023_cluster_20140911_injections.csv"),
            "",
        )
        .unwrap();
        assert_eq!(events.len(), 232);
        let count = |kind: &str, spacecraft: Option<&str>| {
            events
                .iter()
                .filter(|event| event.attributes["kind"] == json!(kind))
                .filter(|event| {
                    spacecraft.is_none_or(|sc| event.attributes["spacecraft"] == json!(sc))
                })
                .count()
        };
        assert_eq!(
            [
                count("dipolarization front", None),
                count("electron injection", None),
                count("proton injection", None)
            ],
            [40, 120, 72]
        );
        assert_eq!(count("proton injection", Some("C4")), 38);
        assert_eq!(count("proton injection", Some("C1")), 0);
        assert_eq!(count("proton injection", Some("C3")), 0);
        let c4_92 = events.iter().filter(|event| {
            event.attributes["spacecraft"] == json!("C4")
                && event.attributes.get("energy_kev").and_then(Value::as_f64) == Some(92.2)
        });
        assert_eq!(c4_92.count(), 9);
    }

    #[test]
    fn the_van_allen_probes_era_storms_are_dataset_s1() {
        let events = kept_table(include_str!("data/remya_2023_storms.csv"), "").unwrap();
        assert_eq!(events.len(), 144);
        assert!(events.iter().all(|event| event.start == event.stop));
        let sym_h = |event: &Item| event.attributes["sym_h_min_nt"].as_f64().unwrap();
        assert!(
            events
                .iter()
                .all(|event| (-234.0..=-50.0).contains(&sym_h(event)))
        );
        let st_patricks_day = starting_at(&events, "2015-03-17T22:47:00Z");
        assert_eq!(sym_h(st_patricks_day), -234.0);
    }

    const SWARM_EMIC: &str = "\
735600.0127,735600.0129,15.359,0.78125,1.5625,-0.0056184,0.22674,0.38563,0.92371,396.5407,2,21.9453,21.929,21.9124,4.1469,4.2344,4.3229,4.3907,4.571,4.6113,-70.6497,-71.6134,-11.7786,-11.446,-61.47868712,-62.16335331,39.87571966,39.54592355,0,1,0,0,0,0,0
735971.3353,735971.3355,16.639,0.19531,NaN,NaN,NaN,NaN,NaN,19775.115,3,15.3517,15.3533,15.355,1.1305,1.1421,1.1558,NaN,NaN,NaN,-15.6631,-16.714,107.6229,107.598,-29.09325034,-30.09665968,179.8950018,179.8192226,1,0,0,0,0,0,0
736343.3291,736343.3293,17.919,0.78125,1.9531,0.018057,0.10363,0.88587,2.2945,NaN,-1,16.9813,16.9565,16.9343,NaN,NaN,182.8559,NaN,NaN,NaN,-71.5424,-70.4084,121.3049,121.7292,-86.6375287,-85.53416809,-179.2372646,-173.7856366,0,1,0,0,0,0,0
736339.2415,736339.2432,148.47,1.1719,1.1719,-0.005957,0.029751,0.14956,3.302,843.6279,2,8.5518,8.4021,8.2856,4.3788,3.3008,2.604,NaN,NaN,3.8652,64.4814,55.0924,23.658,24.531,62.21397828,52.64816348,102.907661,100.3259581,1,1,1,0,0,3,0
";

    #[test]
    fn a_swarm_emic_wave_starts_at_its_datenum_and_lasts_its_duration() {
        let events = swarm_emic(SWARM_EMIC, "").unwrap();
        assert_eq!(events.len(), 4);
        let first = &events[0];
        assert_eq!(first.start, at("2014-01-01T00:18:17.280Z"));
        assert_eq!(first.stop, at("2014-01-01T00:18:32.639Z"));
        assert_eq!(first.attributes["duration_s"], json!(15.359));
        assert_eq!(first.attributes["f_ctr_hz"], json!(0.78125));
        assert_eq!(first.attributes["emic_band"], json!("below He+"));
        assert_eq!(first.attributes["lstar_ctr"], json!(4.571));
        assert_eq!(first.attributes["cgm_lon_end_deg"], json!(39.54592355));
        assert_eq!(first.attributes["pc1_compressional"], json!(false));
        assert_eq!(first.attributes["pc1_transverse"], json!(true));
        assert_eq!(first.attributes["vap_b"], json!(0));
        assert_eq!(first.attributes.len(), 33);
    }

    #[test]
    fn a_swarm_emic_wave_leaves_out_what_the_file_does_not_know() {
        let events = swarm_emic(SWARM_EMIC, "").unwrap();
        let nan_heavy = &events[1];
        assert!(!nan_heavy.attributes.contains_key("f_bw_hz"));
        assert!(!nan_heavy.attributes.contains_key("p2p_max_nt"));
        assert!(!nan_heavy.attributes.contains_key("lstar_ctr"));
        assert_eq!(nan_heavy.attributes["emic_band"], json!("below O+"));
        assert_eq!(events[2].attributes["emic_band"], json!("unknown"));
        assert!(!events[2].attributes.contains_key("b_min_ctr_nt"));
        let flagged = &events[3].attributes;
        assert_eq!(flagged["pc1_matched"], json!(true));
        assert_eq!(flagged["alfven_wave"], json!(false));
        assert_eq!(flagged["vap_a"], json!(3));
    }

    #[test]
    fn a_swarm_emic_file_of_another_layout_is_refused() {
        let v9 = "7.3597e+05,7.3597e+05,15.359,0.78125,1.5625,-0.018418,0.15414,0.57585,1.4473,1.9457,4.5599,0,5.5164,5.6159,5.719,17.607,18.69,19.846,NaN,NaN,NaN,79.709,80.656,30.557,32.061,76.552,77.331,123.09,125.98,0,1,0,0,0,0,0,0,0.50457,0.60583\n";
        assert!(swarm_emic(v9, "").is_err());
    }

    #[test]
    fn the_swarm_emic_lists_read_one_spacecraft_each() {
        for (key, letter, years) in [
            ("swarm-a-emic-waves", 'A', 11),
            ("swarm-b-emic-waves", 'B', 7),
            ("swarm-c-emic-waves", 'C', 11),
        ] {
            let list = LISTS.iter().find(|list| list.key == key).unwrap();
            let Files::Remote(urls) = list.files else {
                panic!("{key} is not remote");
            };
            assert_eq!(urls.len(), years, "{key}");
            assert!(
                urls.iter()
                    .all(|url| url.contains(&format!("Sw{letter}.txt"))),
                "{key}"
            );
        }
    }

    fn count_by<'a>(events: &'a [Item], key: &str) -> HashMap<&'a str, usize> {
        let mut counts = HashMap::new();
        for event in events {
            let value = event.attributes.get(key).and_then(Value::as_str);
            *counts.entry(value.unwrap_or("")).or_default() += 1;
        }
        counts
    }

    #[test]
    fn the_storm_time_emic_waves_are_split_by_mission() {
        let goes = include_str!("data/whitney_aegerter_2026_emic_goes.csv");
        let mms = include_str!("data/whitney_aegerter_2026_emic_mms.csv");
        let rbsp = include_str!("data/whitney_aegerter_2026_emic_rbsp.csv");
        let themis = include_str!("data/whitney_aegerter_2026_emic_themis.csv");
        let lists = [goes, mms, rbsp, themis].map(|text| kept_table(text, "").unwrap());
        assert_eq!(lists.each_ref().map(Vec::len), [2521, 6032, 883, 3085]);
        let all: Vec<Item> = lists.concat();
        let phases = count_by(&all, "phase");
        assert_eq!(
            [
                phases["pre-storm"],
                phases["initial"],
                phases["main"],
                phases["recovery"]
            ],
            [1033, 597, 3239, 7652]
        );
        assert!(all.iter().all(|wave| wave.start < wave.stop));
        let storms: std::collections::HashSet<_> = lists[0]
            .iter()
            .map(|wave| wave.attributes["storm"].as_str().unwrap())
            .collect();
        assert_eq!(storms.len(), 79, "the paper's 79 storms");
    }

    #[test]
    fn the_goes_emic_waves_sit_at_geostationary_orbit() {
        let goes =
            kept_table(include_str!("data/whitney_aegerter_2026_emic_goes.csv"), "").unwrap();
        let radius = |wave: &Item| {
            ["x_gsm_re", "y_gsm_re", "z_gsm_re"]
                .map(|key| wave.attributes[key].as_f64().unwrap().powi(2))
                .iter()
                .sum::<f64>()
                .sqrt()
        };
        assert!(goes.iter().all(|wave| (6.5..6.7).contains(&radius(wave))));
        let first = starting_at(&goes, "2015-09-07T08:15:03Z");
        assert_eq!(first.stop, at("2015-09-07T08:21:16Z"));
        assert_eq!(first.attributes["wave_id"], json!("GOES15-1"));
        assert_eq!(first.attributes["peaks"].as_f64(), Some(6.0));
    }

    #[test]
    fn the_harmonic_emic_waves_mark_the_chen_survey() {
        let events = kept_table(include_str!("data/chen_2019_gu_2025_rbsp_emic.csv"), "").unwrap();
        assert_eq!(events.len(), 1561);
        let probes = count_by(&events, "probe");
        assert_eq!((probes["RBSP-A"], probes["RBSP-B"]), (767, 794));
        let kinds = count_by(&events, "harmonics");
        let [fundamental, es, em, both] = [
            "fundamental only",
            "ES harmonics",
            "EM harmonics",
            "ES and EM harmonics",
        ]
        .map(|kind| kinds[kind]);
        assert_eq!(fundamental, 72, "the paper's 72 fundamental events");
        assert_eq!(es + both, 85, "the paper's 85 ES harmonic events");
        assert_eq!(em + both, 53, "the paper's 53 EM harmonic events");
        let last = events
            .iter()
            .filter(|event| event.attributes.contains_key("harmonics"))
            .filter_map(|event| event.attributes["event_number"].as_f64())
            .fold(0.0, f64::max);
        assert_eq!(last, 932.0, "classified up to 26 January 2017");
    }

    #[test]
    fn the_mms_magnetosheath_jets_are_the_papers_final_cases() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "mms-magnetosheath-jets-raptis")
            .unwrap();
        let Files::Kept(table) = list.files else {
            panic!("the Raptis jets are not kept");
        };
        let jets = (list.read)(table, list.part).unwrap();
        assert_eq!(jets.len(), 1282);
        assert!(jets.iter().all(|jet| jet.start == jet.stop));
        let classes = count_by(&jets, "class");
        let finals = [
            "quasi-parallel",
            "quasi-perpendicular",
            "boundary",
            "encapsulated",
        ]
        .map(|class| classes[class]);
        assert_eq!(finals, [860, 211, 154, 57], "Table 3's final cases");
        let last = starting_at(&jets, "2019-03-26T15:58:13Z");
        assert_eq!(last.attributes["class"], json!("quasi-perpendicular"));
    }

    #[test]
    fn the_cluster_mms_magnetosheath_crossings_match_the_papers_tables() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "cluster-mms-magnetosheath-munteanu")
            .unwrap();
        let Files::Kept(table) = list.files else {
            panic!("the TWISTER catalogue is not kept");
        };
        let crossings = (list.read)(table, list.part).unwrap();
        assert_eq!(crossings.len(), 117);
        let geometry = |key: &str| {
            let counts = count_by(&crossings, key);
            [
                counts.get("quasi-perpendicular"),
                counts.get("quasi-parallel"),
            ]
            .map(|count| count.copied().unwrap_or(0))
        };
        assert_eq!(geometry("c4_bow_shock_mvab"), [76, 41], "Table 2");
        assert_eq!(geometry("c4_bow_shock_model"), [72, 31], "Table 2");
        assert_eq!(geometry("m4_bow_shock_mvab"), [62, 38], "Table 2");
        assert_eq!(geometry("m4_bow_shock_model"), [56, 50], "Table 2");
        let first = &crossings[0];
        assert_eq!(first.attributes["event"], json!("201701ev01"));
        assert_eq!(
            (first.start, first.stop),
            (at("2017-01-03T01:00:00Z"), at("2017-01-03T08:00:00Z"))
        );
        assert_eq!(first.attributes["c4_start"], json!("2017-01-02T20:00:00Z"));
        let closest = crossings
            .iter()
            .min_by(|a, b| {
                let mid = |c: &Item| c.attributes["separation_re_mid"].as_f64().unwrap();
                mid(a).total_cmp(&mid(b))
            })
            .unwrap();
        assert_eq!(
            closest.attributes["event"],
            json!("202104ev03"),
            "1.48 Earth radii"
        );
    }

    const CLUSTER_JETS: &str = "\
#  Subsolar magnetosheath jets identified in Cluster
#    column 6: minimal quality flag for jet interval
#
    1           1    2001-02-04/01:23:32    2001-02-04/01:23:37    2001-02-04/01:23:40    3
    2           3    2001-02-04/01:23:36    2001-02-04/01:23:36    2001-02-04/01:23:41    1
 2771           1    2015-02-03/01:25:30    2015-02-03/01:25:33    2015-02-03/01:25:39    NaN
";

    #[test]
    fn a_cluster_jet_runs_from_its_start_to_its_end_with_its_peak() {
        let jets = cluster_jets(CLUSTER_JETS, "").unwrap();
        assert_eq!(jets.len(), 3);
        let first = &jets[0];
        assert_eq!(
            (first.start, first.stop),
            (at("2001-02-04T01:23:32Z"), at("2001-02-04T01:23:40Z"))
        );
        assert_eq!(first.attributes["spacecraft"], json!("C1"));
        assert_eq!(first.attributes["jet_number"], json!(1));
        assert_eq!(
            first.attributes["max_ratio_time"],
            json!("2001-02-04T01:23:37Z")
        );
        assert_eq!(first.attributes["quality_flag"], json!(3));
        assert_eq!(jets[1].attributes["spacecraft"], json!("C3"));
        assert!(
            !jets[2].attributes.contains_key("quality_flag"),
            "NaN after 2014"
        );
        assert_ne!(jets[0].id, jets[1].id);
    }

    #[test]
    fn a_cluster_magnetosheath_interval_has_no_peak() {
        let text = "#  Subsolar magnetosheath intervals identified in Cluster\n    1           1    2001-02-04/00:41:26    2001-02-04/00:54:49    3\n";
        let intervals = cluster_magnetosheath(text, "").unwrap();
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].stop, at("2001-02-04T00:54:49Z"));
        assert_eq!(intervals[0].attributes["interval_number"], json!(1));
        assert!(!intervals[0].attributes.contains_key("max_ratio_time"));
    }

    #[test]
    fn a_cluster_row_of_the_wrong_width_or_spacecraft_is_refused() {
        assert!(cluster_jets("1 1 2001-02-04/01:23:32 2001-02-04/01:23:40 3\n", "").is_err());
        assert!(cluster_magnetosheath(CLUSTER_JETS, "").is_err());
        assert!(
            cluster_jets(
                "1 2 2001-02-04/01:23:32 2001-02-04/01:23:37 2001-02-04/01:23:40 3\n",
                ""
            )
            .is_err()
        );
    }

    #[test]
    fn the_cluster_lists_read_their_osf_files() {
        for key in [
            "cluster-magnetosheath-poppelwerth",
            "cluster-jets-plaschke",
            "cluster-jets-archer",
            "cluster-jets-koller",
        ] {
            let list = LISTS.iter().find(|list| list.key == key).unwrap();
            let Files::Remote([url]) = list.files else {
                panic!("{key} is not one remote file");
            };
            // osf.io/download redirects to files.de-1.osf.io, another host, which the relay
            // does not follow: the file server's own link is the one that downloads.
            assert!(
                url.starts_with(
                    "https://files.de-1.osf.io/v1/resources/xvdy6/providers/osfstorage/"
                ),
                "{key}: {url}"
            );
        }
    }

    const MAVEN_JETS: &str = "\
event_ID,start_s,end_s,peak_s,peak_nPa,background_nPa,ratio,background_good_fraction,start_UTC,end_UTC,peak_UTC,MSO_x_Rm,MSO_y_Rm,MSO_z_Rm,side,distance_type,distance_Rm,member_peak_count,legacy_pass,native_pass,event_pass
20141010-001,20356.35461033077,20367.253245136337,20360.0,0.9397630362510152,0.4337741776671986,2.166479898146502,1.0,2014-10-10 05:39:16.354610331,2014-10-10 05:39:27.253245135,2014-10-10 05:39:20,0.3102636415400499,1.3606075506711903,-0.8366472358754987,dayside,r,1.627112482744589,,,,
20251201-001,15012.646775658117,15023.29246789352,15015.0,457.6780769966076,133.25322768632918,3.434649088380484,1.0,2025-12-01 04:10:12.646775658,2025-12-01 04:10:23.292467894,2025-12-01 04:10:15,0.9851661333530024,-0.6635131222894235,1.0204987467178046,dayside,r,1.5659564699596775,1.0,True,True,False
";

    #[test]
    fn a_maven_jet_keeps_its_peak_and_position_and_leaves_out_the_legacy_fields() {
        let jets = maven_jets(MAVEN_JETS, "").unwrap();
        assert_eq!(jets.len(), 2);
        let first = &jets[0];
        assert_eq!(first.id, "20141010-001");
        assert_eq!(first.start, at("2014-10-10T05:39:16.354610331Z"));
        assert_eq!(first.stop, at("2014-10-10T05:39:27.253245135Z"));
        assert_eq!(first.attributes["event_id"], json!("20141010-001"));
        assert_eq!(first.attributes["peak_time"], json!("2014-10-10T05:39:20Z"));
        assert_eq!(first.attributes["ratio"], json!(2.166479898146502));
        assert_eq!(first.attributes["side"], json!("dayside"));
        assert_eq!(first.attributes["mso_x_rm"], json!(0.3102636415400499));
        for left_out in [
            "start_s",
            "background_good_fraction",
            "distance_type",
            "event_pass",
        ] {
            assert!(!first.attributes.contains_key(left_out), "{left_out}");
        }
        let last = &jets[1];
        assert_eq!(last.attributes["member_peak_count"], json!(1.0));
        assert_eq!(last.attributes["native_pass"], json!(true));
        assert_eq!(last.attributes["event_pass"], json!(false));
    }

    #[test]
    fn a_maven_jet_file_without_its_columns_is_refused() {
        assert!(maven_jets("event_ID,start_UTC\n1,2014-10-10 05:39:16\n", "").is_err());
        let odd_flag = MAVEN_JETS.replace("True,True,False", "True,True,maybe");
        assert!(maven_jets(&odd_flag, "").is_err());
    }

    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in files {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file(*name, options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn the_files_of_an_archive_that_fit_the_pattern_are_read_in_name_order() {
        let archive = zip_of(&[
            ("db/monthly/jets_201411.csv", "b"),
            ("db/README.md", "not a list"),
            ("db/monthly/jets_201410.csv", "a"),
        ]);
        let texts = unzipped(&archive, "db/monthly/jets_######.csv").unwrap();
        assert_eq!(texts, ["a", "b"]);
        assert!(unzipped(&archive, "db/monthly/other_*.csv").is_err());
        assert!(unzipped(b"not a zip", "*").is_err());
    }

    #[test]
    fn the_maven_jets_are_read_from_the_zenodo_archive() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "maven-magnetosheath-jets-du")
            .unwrap();
        let Files::Zipped { url, pattern } = list.files else {
            panic!("the MAVEN jets are not zipped");
        };
        assert!(url.starts_with("https://zenodo.org/api/records/23453254/files/"));
        assert!(linked(
            pattern,
            "MAVEN_jet_database_20141001_20251205/monthly/jets_201410.csv"
        ));
    }

    #[test]
    fn the_hildcaas_are_the_2021_update_of_the_2013_list() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "hildcaas-hajra")
            .unwrap();
        let Files::Kept(table) = list.files else {
            panic!("the HILDCAAs are not kept");
        };
        let events = (list.read)(table, list.part).unwrap();
        assert_eq!(events.len(), 145);
        let to_2011 = events
            .iter()
            .filter(|event| event.start < at("2012-01-01T00:00:00Z"));
        assert_eq!(to_2011.count(), 133, "Hajra et al. (2013)");
        let days =
            |event: &Item| (event.stop.unix_micros() - event.start.unix_micros()) as f64 / 86.4e9;
        assert!(
            events.iter().all(|event| days(event) >= 2.0),
            "at least 2 days by definition"
        );
        let longest = events.iter().map(days).fold(0.0, f64::max);
        assert!(
            (12.3..12.5).contains(&longest),
            "12.4 days in Table 1: {longest}"
        );
        assert_eq!(events[0].start, at("1975-01-03T12:43:00Z"));
    }

    #[test]
    fn the_saturn_patchy_aurora_events_are_whole_days_of_table_1() {
        let days = kept_table(include_str!("data/guo_2021_saturn_rmaps.csv"), "").unwrap();
        assert_eq!(days.len(), 6);
        assert_eq!(
            days[0].start,
            at("2008-07-15T00:00:00Z"),
            "2008-197, the paper's case"
        );
        assert_eq!(days[0].stop, at("2008-07-16T00:00:00Z"));
        assert_eq!(days[3].attributes["rotating_ena_patch"], json!("no data"));
    }

    #[test]
    fn the_extreme_gics_pass_each_stations_threshold() {
        for (table, count, threshold, largest) in [
            (
                include_str!("data/belakhovsky_2026_extreme_gic_vkh.csv"),
                92,
                20.0,
                71.5,
            ),
            (
                include_str!("data/belakhovsky_2026_extreme_gic_knd.csv"),
                32,
                5.0,
                27.49,
            ),
        ] {
            let bursts = kept_table(table, "").unwrap();
            assert_eq!(bursts.len(), count);
            let amplitudes = bursts
                .iter()
                .map(|burst| burst.attributes["gic_a"].as_f64().unwrap().abs());
            assert!(amplitudes.clone().all(|amplitude| amplitude >= threshold));
            assert_eq!(amplitudes.fold(0.0, f64::max), largest);
        }
    }

    #[test]
    fn the_llbl_intervals_are_both_blocks_of_the_spreadsheet() {
        let intervals = kept_table(include_str!("data/wang_2025_messenger_llbl.csv"), "").unwrap();
        assert_eq!(intervals.len(), 201);
        let unexplained = intervals
            .iter()
            .filter(|interval| interval.attributes["population"] == json!("undetermined"))
            .count();
        assert_eq!(unexplained, 110);
        let shifted = intervals
            .iter()
            .filter(|interval| interval.attributes["population"] == json!("energy-shifted"));
        assert!(
            shifted
                .clone()
                .all(|interval| interval.attributes["type"] == json!(3.0))
        );
        assert_eq!(shifted.count(), 37);
        assert_eq!(intervals[0].start, at("2011-04-22T05:20:00Z"));
        assert_eq!(intervals[200].stop, at("2015-04-29T01:25:00Z"));
    }

    #[test]
    fn a_nguyen_row_repeated_but_for_its_index_is_one_event() {
        let text = ",begin,end,proba\n\
                    0,2007-05-03 11:18:40,2007-05-03 11:19:25,\n\
                    1,2007-05-03 11:18:40,2007-05-03 11:19:25,\n\
                    2,2007-04-09 01:19:00,2007-04-09 01:29:00,0.8174355881643369\n";
        let events = nguyen_events(text, "").unwrap();
        assert_eq!(events[0].id, events[1].id);
        assert_ne!(events[0].id, events[2].id);
        assert_eq!(
            events[0].attributes,
            json!({"row": 0.0}).as_object().unwrap().clone()
        );
        assert_eq!(
            events[2].attributes["probability"],
            json!(0.8174355881643369)
        );
        assert_eq!(events[2].stop, at("2007-04-09T01:29:00Z"));
    }

    #[test]
    fn a_solar_wind_structure_lasts_until_the_next_one_starts() {
        let text = "Year , day of year, hour, minutes of structure start time, structure type: 0=unclear;1=CME-related;2=corotating stream;3=slow solar wind\n\
                    2004 , 104 , 00 , 00 ,   3\n\
                    2004 , 104 , 00 , 00 ,   3\n\
                    2004 , 105 , 12 , 30 ,   1\n\
                    2004 , 107 , 00 , 00 ,   3\n\
                    2004 , 110 , 06 , 00 ,  -1\n";
        let slow = richardson_structures(text, "3").unwrap();
        assert_eq!(slow.len(), 2, "a repeated row is one structure");
        assert_eq!(slow[0].start, at("2004-04-13T00:00:00Z"));
        assert_eq!(slow[0].stop, at("2004-04-14T12:30:00Z"));
        assert_eq!(
            slow[1].stop,
            at("2004-04-19T06:00:00Z"),
            "until the end mark"
        );
        let cmes = richardson_structures(text, "1").unwrap();
        assert_eq!(cmes.len(), 1);
        assert_eq!(cmes[0].stop, at("2004-04-16T00:00:00Z"));
        assert!(richardson_structures("header\n2004 , 104 , 00 , 00 , 7\n", "1").is_err());
        let tabbed = "Year \t day\n2004 \t 105 \t 12 \t 30 \t 1\n2004 \t 107 \t 00 \t 00 \t 3\n";
        assert_eq!(
            richardson_structures(tabbed, "1").unwrap()[0].stop,
            at("2004-04-16T00:00:00Z")
        );
    }

    #[test]
    fn the_kelvin_helmholtz_events_are_tables_1_and_2() {
        let linear =
            kept_table(include_str!("data/radhakrishnan_2024_linear_khi.csv"), "").unwrap();
        let nonlinear = kept_table(
            include_str!("data/radhakrishnan_2024_nonlinear_khi.csv"),
            "",
        )
        .unwrap();
        assert_eq!((linear.len(), nonlinear.len()), (20, 23));
        let printed_with_a_comma = starting_at(&linear, "2019-10-02T16:00:00Z");
        assert_eq!(printed_with_a_comma.attributes["y_gse_re"], json!(22.43));
        let across_midnight = starting_at(&nonlinear, "2020-06-21T20:30:00Z");
        assert_eq!(across_midnight.stop, at("2020-06-22T04:30:00Z"));
    }

    #[test]
    fn the_juno_magnetosheath_segments_are_the_443_of_the_dataset() {
        let segments =
            kept_table(include_str!("data/wang_2026_juno_magnetosheath.csv"), "").unwrap();
        assert_eq!(segments.len(), 443);
        assert_eq!(segments[0].start, at("2016-06-24T08:16:30Z"), "2016-176");
        assert_eq!(segments[442].attributes["segment"], json!(443.0));
        let days = segments
            .iter()
            .map(|segment| (segment.stop.unix_micros() - segment.start.unix_micros()) as f64)
            .sum::<f64>()
            / 86.4e9;
        assert!((234.0..234.3).contains(&days), "{days}");
    }

    #[test]
    fn the_wave_storms_last_at_least_4_hours() {
        let storms = kept_table(include_str!("data/ojuva_2026_pc5_wave_storms.csv"), "").unwrap();
        assert_eq!(storms.len(), 813);
        let intense = storms
            .iter()
            .filter(|storm| storm.attributes["class"] == json!("intense"))
            .count();
        assert_eq!(intense, 109);
        let four_hours = 4 * 3_600_000_000;
        assert!(
            storms
                .iter()
                .all(|storm| storm.stop.unix_micros() - storm.start.unix_micros() >= four_hours)
        );
    }

    #[test]
    fn the_seo_crossings_last_their_thickness_at_100_km_per_second() {
        let crossings =
            kept_table(include_str!("data/seo_2026_cassini_magnetopause.csv"), "").unwrap();
        assert_eq!(crossings.len(), 652);
        let inbound = crossings
            .iter()
            .filter(|crossing| crossing.attributes["direction"] == json!("inbound"))
            .count();
        assert_eq!(inbound, 332);
        for crossing in &crossings {
            let seconds = (crossing.stop.unix_micros() - crossing.start.unix_micros()) as f64 / 1e6;
            let thickness = crossing.attributes["thickness_km"].as_f64().unwrap();
            assert!((seconds * 100.0 - thickness).abs() <= 100.0, "{seconds} s");
        }
        assert_eq!(crossings[0].start, at("2004-06-28T20:41:35Z"));
    }

    #[test]
    fn a_toy_edens_region_interval_keeps_its_probe_not_its_region() {
        let text =
            "start,stop,probe,region\n2015-09-02 17:06:00,2015-09-02 17:25:59,mms1,magnetosheath\n";
        let intervals = toy_edens_regions(text, "").unwrap();
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].start, at("2015-09-02T17:06:00Z"));
        assert_eq!(intervals[0].stop, at("2015-09-02T17:25:59Z"));
        assert_eq!(
            intervals[0].attributes,
            json!({"probe": "mms1"}).as_object().unwrap().clone()
        );
    }

    #[test]
    fn the_storm_drivers_are_609_icme_or_hss_storms_of_821() {
        let storms = kept_table(include_str!("data/marchezi_2025_storm_drivers.csv"), "").unwrap();
        assert_eq!(storms.len(), 821);
        let driven = storms
            .iter()
            .filter(|storm| storm.attributes["driver"] != json!("Undefined"))
            .count();
        assert_eq!(driven, 609, "the storms of Marchezi et al. (2026)");
    }

    #[test]
    fn the_ulysses_dust_impacts_are_the_pds_table() {
        let impacts = kept_table(include_str!("data/ulysses_dds_impacts.csv"), "").unwrap();
        assert_eq!(impacts.len(), 6719, "ROWS of the PDS label");
        assert_eq!(impacts[0].start, at("1990-10-28T13:53:00Z"));
        assert_eq!(impacts[6718].start, at("2007-11-30T08:17:00Z"));
        let sounder_on = impacts
            .iter()
            .filter(|impact| impact.attributes["sounder_flag"] == json!(1.0))
            .count();
        assert_eq!(sounder_on, 29);
    }

    #[test]
    fn the_idex_candidates_are_the_curated_list_with_their_l2a_values() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "imap-idex-candidate-dust-impacts")
            .unwrap();
        let Files::Kept(table) = list.files else {
            panic!("the IDEX candidates are not kept");
        };
        let candidates = (list.read)(table, list.part).unwrap();
        assert_eq!(candidates.len(), 86, "the CMAD's list");
        assert_eq!(candidates[0].start, at("2025-11-26T12:13:02.034Z"));
        assert_eq!(candidates[85].start, at("2026-07-31T21:10:45.485Z"));
        let with_l2a = candidates
            .iter()
            .filter(|candidate| candidate.attributes.contains_key("l2a_epoch"))
            .count();
        assert_eq!(
            with_l2a, 68,
            "every candidate from 16 February 2026 has its record"
        );
    }

    #[test]
    fn the_wind_dust_impacts_are_every_impact_of_the_l3_dataset() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "wind-dust-impacts-waves")
            .unwrap();
        let Files::Kept(table) = list.files else {
            panic!("the Wind dust impacts are not kept");
        };
        let impacts = (list.read)(table, list.part).unwrap();
        assert_eq!(
            impacts.len(),
            140021,
            "the 10,471 daily files, less 1,417 empty days"
        );
        assert_eq!(impacts[0].start, at("1995-02-01T23:36:33.691Z"));
        assert_eq!(
            impacts[0].stop,
            at("1995-02-01T23:36:33.708Z"),
            "one 17 ms snapshot"
        );
        assert_eq!(impacts[140020].start, at("2023-08-31T19:43:17.105Z"));
        assert_eq!(count_by(&impacts, "location")["magnetosphere"], 843);
        assert_eq!(count_by(&impacts, "ch1_type")["Type A"], 60501);
    }

    #[test]
    fn the_galileo_dust_impacts_are_the_pds_table() {
        let impacts = kept_table(include_str!("data/galileo_dds_impacts.csv"), "").unwrap();
        assert_eq!(impacts.len(), 21250, "ROWS of the PDS label");
        let without_speed = impacts
            .iter()
            .filter(|impact| !impact.attributes.contains_key("speed_km_s"))
            .count();
        assert_eq!(without_speed, 2138, "99.9 means no speed");
        assert_eq!(impacts[0].start, at("1989-12-31T10:08:47Z"));
    }

    #[test]
    fn the_juno_dust_detections_are_in_utc_from_the_juno_clock() {
        let detections = kept_table(
            include_str!("data/jorgensen_2021_juno_idp_detections.csv"),
            "",
        )
        .unwrap();
        assert_eq!(detections.len(), 21156, "21,160 rows, 4 repeated");
        let first = &detections[0];
        assert_eq!(first.start, at("2013-01-01T02:04:03.819Z"));
        assert_eq!(first.attributes["sclk_seconds"], json!(410277909.03186035));
        assert!(
            detections
                .iter()
                .all(|detection| detection.start < at("2016-07-05T00:00:00Z")),
            "cruise only, before Jupiter orbit insertion"
        );
    }

    #[test]
    fn the_rosetta_mirror_modes_are_the_papers_565() {
        let modes = kept_table(
            include_str!("data/tello_fallau_2023_rosetta_mirror_modes.csv"),
            "",
        )
        .unwrap();
        assert_eq!(modes.len(), 565);
        assert!(
            modes
                .iter()
                .all(|mode| mode.attributes["pearson_b_n"].as_f64() < Some(-0.7))
        );
    }

    #[test]
    fn the_slow_electron_holes_are_millisecond_structures_of_one_interval() {
        let holes = kept_table(
            include_str!("data/shaikh_2024_mms_slow_electron_holes.csv"),
            "",
        )
        .unwrap();
        assert_eq!(holes.len(), 657, "662 rows, 5 repeated");
        assert!(holes.iter().all(|hole| {
            let micros = hole.stop.unix_micros() - hole.start.unix_micros();
            hole.start >= at("2016-11-02T09:31:15Z") && (500..12_000).contains(&micros)
        }));
    }

    #[test]
    fn the_mms_ech_events_are_both_files_of_the_deposit() {
        let events = kept_table(include_str!("data/liu_2026_mms_ech.csv"), "").unwrap();
        assert_eq!(events.len(), 5384, "2,626 + 2,758");
        let first_file = events
            .iter()
            .filter(|event| event.attributes["list"] == json!(1.0))
            .count();
        assert_eq!(first_file, 2626);
        let shortest = events
            .iter()
            .map(|event| event.stop.unix_micros() - event.start.unix_micros())
            .min()
            .unwrap();
        assert!(shortest >= 96_000_000, "at least 96 s by the paper");
    }

    #[test]
    fn the_artemis_ech_waves_are_both_probes_intervals() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "artemis-ech-waves-poppe")
            .unwrap();
        let Files::Kept(table) = list.files else {
            panic!("not kept");
        };
        let waves = (list.read)(table, list.part).unwrap();
        assert_eq!(waves.len(), 2002);
        let p1 = waves
            .iter()
            .filter(|wave| wave.attributes["probe"] == json!("THEMIS-B (ARTEMIS P1)"))
            .count();
        assert_eq!(p1, 1082);
        let swapped = starting_at(&waves, "2022-11-06T21:05:35Z");
        assert_eq!(swapped.stop, at("2022-11-06T21:15:01Z"));
        assert_eq!(swapped.attributes["times_swapped"], json!("yes"));
    }

    #[test]
    fn the_wikipedia_lists_are_its_two_tables_with_their_references() {
        let kept = |key: &str| {
            let list = LISTS.iter().find(|list| list.key == key).unwrap();
            let Files::Kept(table) = list.files else {
                panic!("{key} is not kept");
            };
            assert!(list.about.contains("1390421296"), "names the page revision");
            (list.read)(table, list.part).unwrap()
        };
        let flares = kept("largest-soft-x-ray-flares-wikipedia");
        assert_eq!(flares.len(), 10);
        assert_eq!(flares[0].attributes["sxr_class"], json!(">X28+"));
        assert_eq!(flares[0].start, at("2003-11-04T19:29:00Z"));
        assert_eq!(flares[0].stop, at("2003-11-04T20:06:00Z"));
        let missed = kept("cmes-missing-earth-wikipedia");
        assert_eq!(missed.len(), 5);
        let july_2012 = starting_at(&missed, "2012-07-23T00:00:00Z");
        let references = july_2012.attributes["references"].as_str().unwrap();
        assert!(references.contains("https://doi.org/10.1002/swe.20097"));
    }

    #[test]
    fn every_kept_list_counts_as_many_events_as_rows() {
        for list in LISTS.iter() {
            let Files::Kept(table) = list.files else {
                continue;
            };
            let items = (list.read)(table, list.part).unwrap();
            let ids: std::collections::HashSet<&str> =
                items.iter().map(|item| item.id.as_str()).collect();
            assert_eq!(ids.len(), items.len(), "{} repeats a row", list.key);
        }
    }

    #[test]
    fn the_storms_are_a_day_up_to_1963_then_the_dst_hour() {
        let list = LISTS
            .iter()
            .find(|list| list.key == "geomagnetic-storms-hajra")
            .unwrap();
        let Files::Kept(table) = list.files else {
            panic!("the storms are not kept");
        };
        let storms = (list.read)(table, list.part).unwrap();
        assert_eq!(storms.len(), 1522, "8 April 1959 is listed twice");
        let hours =
            |event: &&Item| (event.stop.unix_micros() - event.start.unix_micros()) / 3_600_000_000;
        let (days, by_hour): (Vec<_>, Vec<_>) = storms
            .iter()
            .partition(|storm| storm.start < at("1964-01-01T00:00:00Z"));
        assert_eq!(days.len(), 237);
        assert!(days.iter().all(|storm| hours(storm) == 24));
        assert!(by_hour.iter().all(|storm| hours(storm) == 1));
        let march_1989 = starting_at(&storms, "1989-03-14T01:00:00Z");
        assert_eq!(march_1989.attributes["dst_peak_nt"], json!(-589.0));
        let first_decimal = starting_at(&storms, "1964-01-02T10:00:00Z");
        assert_eq!(first_decimal.attributes["decimal_year"], json!(1964.00659));
    }

    #[test]
    fn the_polar_uvi_breakups_keep_an_unreadable_second_time_as_written() {
        let breakups = kept_events("polar-uvi-auroral-breakups-liou");
        assert_eq!(breakups.len(), 2539);
        let first = starting_at(&breakups, "1996-03-30T04:11:30Z");
        assert_eq!(first.stop, at("1996-03-30T04:11:57Z"));
        assert_eq!(first.attributes["mlt_h"], json!(23.95), "359.3 degrees");
        let slashed = starting_at(&breakups, "1996-04-23T10:08:24Z");
        assert_eq!(slashed.attributes["mlat_deg"], json!(64.0), "printed 64/0");
        let backwards = starting_at(&breakups, "1996-05-02T21:51:20Z");
        assert_eq!(backwards.stop, backwards.start);
        assert_eq!(backwards.attributes["time2_as_written"], json!("21:41:47"));
        let south = breakups
            .iter()
            .filter(|breakup| breakup.attributes["mlat_deg"].as_f64() < Some(0.0))
            .count();
        assert_eq!(south, 536);
        assert_eq!(kept_events("sml-substorm-onsets-ohtani").len(), 14777);
        assert_eq!(kept_events("steve-ground-imagers-zhang").len(), 34);
        let fuv = kept_events("steve-dmsp-ssusi-fuv-zhang");
        let third = starting_at(&fuv, "2016-05-08T06:10:00Z");
        assert_eq!(third.attributes["ae_nt"], json!(1300.0));
        assert_eq!(third.attributes["dmsp"], json!("F17"));
    }

    #[test]
    fn the_enceladus_events_away_from_flybys_are_table_1() {
        let events = kept_events("cassini-enceladus-saturn-interaction-hadid");
        assert_eq!(events.len(), 17);
        let farthest = starting_at(&events, "2008-10-02T10:18:58Z");
        assert_eq!(farthest.stop, at("2008-10-02T10:19:34Z"));
        assert_eq!(farthest.attributes["distance_re"], json!(2186.0));
        assert_eq!(farthest.attributes["poynting_flux_w_m2"], json!(7.4e-7));
        let as_printed = starting_at(&events, "2016-01-14T03:08:39Z");
        assert_eq!(as_printed.attributes["encounter"], json!(115.0));
        let noisy = starting_at(&events, "2008-06-30T07:26:00Z");
        assert!(!noisy.attributes.contains_key("alfven_waves"));
        assert_eq!(noisy.attributes["electron_beam"], json!("yes"));
        let with_alfven_waves = events
            .iter()
            .filter(|event| event.attributes.get("alfven_waves") == Some(&json!("yes")))
            .count();
        assert_eq!(with_alfven_waves, 14);
    }

    #[test]
    fn a_radial_alignment_is_its_day_and_says_whether_it_was_predicted() {
        let alignments = kept_events("spacecraft-radial-alignments-telloni");
        assert_eq!(alignments.len(), 256);
        let helios = starting_at(&alignments, "1976-03-08T00:00:00Z");
        assert_eq!(helios.stop, at("1976-03-09T00:00:00Z"));
        assert_eq!(helios.attributes["spacecraft_1"], json!("Helios 1"));
        assert_eq!(
            helios.attributes["studied_in"],
            json!("Schwartz and Marsch (1983)")
        );
        assert!(!helios.attributes.contains_key("predicted"));
        let planned = alignments
            .iter()
            .filter(|alignment| alignment.attributes.contains_key("predicted"))
            .count();
        assert_eq!(planned, 88);
    }

    #[test]
    fn the_large_gic_events_are_table_1() {
        let events = kept_table(include_str!("data/zhao_2026_large_gic_events.csv"), "").unwrap();
        assert_eq!(events.len(), 81);
        let intense = events
            .iter()
            .filter(|event| event.attributes["symh_min_nt"].as_f64() <= Some(-100.0))
            .count();
        assert_eq!(intense, 67, "67 of the 81 in intense storms");
        let april = events
            .iter()
            .filter(|event| event.start.rfc3339().unwrap().starts_with("2000-04-06"))
            .collect::<Vec<_>>();
        assert_eq!(april.len(), 3, "the paper's case study");
        assert!(
            april
                .iter()
                .all(|event| event.attributes["symh_min_nt"] == json!(-320.0))
        );
        let third = starting_at(&events, "1999-09-22T20:47:30Z");
        assert_eq!(third.stop, at("1999-09-23T00:29:30Z"), "h: the next day");
    }

    #[test]
    fn the_triple_conjunctions_are_table_a1() {
        let conjunctions = kept_table(
            include_str!("data/george_2026_triple_conjunctions_preprint.csv"),
            "",
        )
        .unwrap();
        assert_eq!(conjunctions.len(), 13);
        let themis = conjunctions
            .iter()
            .filter(|row| row.attributes["bbf_spacecraft"] != json!("MMS"))
            .count();
        assert_eq!(themis, 10, "10 THEMIS and 3 MMS BBFs");
        let case = starting_at(&conjunctions, "2018-01-31T13:44:00Z");
        assert_eq!(case.attributes["bbf_spacecraft"], json!("THEMIS A"));
        assert_eq!(case.attributes["radar"], json!("Poker Flat (PFISR)"));
    }

    #[test]
    fn the_goes_flares_are_the_hec_table_once_each() {
        let flares = kept_events("goes-xray-flares");
        assert_eq!(flares.len(), 97_621, "97,782 rows, 161 repeated");
        let x_class = flares
            .iter()
            .filter(|flare| {
                flare.attributes["xray_class"]
                    .as_str()
                    .is_some_and(|class| class.starts_with('X'))
            })
            .count();
        assert_eq!(x_class, 601);
        let halloween = starting_at(&flares, "2003-11-04T19:29:00Z");
        assert_eq!(halloween.attributes["xray_class"], json!("X28.0"));
        assert_eq!(halloween.attributes["peak_flux_w_m2"], json!(0.0028));
        assert_eq!(
            halloween.attributes["peak_time"],
            json!("2003-11-04T19:50:00Z")
        );
        let no_end = starting_at(&flares, "1995-03-16T14:13:00Z");
        assert_eq!(no_end.stop, no_end.start);
    }

    #[test]
    fn the_dmsp_cusp_crossings_are_the_zenodo_file_once_each() {
        let crossings = kept_events("dmsp-cusp-crossings-zhu-preprint");
        assert_eq!(crossings.len(), 48_051, "48,056 rows, 5 repeated");
        let south = crossings
            .iter()
            .filter(|crossing| crossing.attributes["hemisphere"] == json!("S"))
            .count();
        assert_eq!(south, 5_118);
        let first = starting_at(&crossings, "1987-01-12T10:35:14Z");
        assert_eq!(first.attributes["spacecraft"], json!("DMSP F06"));
        assert_eq!(first.stop, at("1987-01-12T10:35:16Z"));
    }

    #[test]
    fn the_banded_chorus_events_are_the_zenodo_file() {
        let events = kept_events("banded-chorus-min");
        assert_eq!(events.len(), 8_392);
        let arase = events
            .iter()
            .filter(|event| event.attributes["spacecraft"] == json!("Arase"))
            .count();
        assert_eq!(arase, 41);
        assert!(events.iter().all(|event| {
            let gap = |name: &str| event.attributes[name].as_f64().unwrap();
            gap("gap_bottom_fceeq") < gap("gap_top_fceeq")
        }));
    }

    #[test]
    fn the_skr_low_frequency_extensions_are_the_tfcat_polygons() {
        let bursts = kept_events("saturn-skr-low-frequency-extensions-odwyer");
        assert_eq!(bursts.len(), 984);
        let standard = bursts
            .iter()
            .filter(|burst| burst.attributes["type"] == json!("LFE"))
            .count();
        assert_eq!(standard, 479);
        let first = starting_at(&bursts, "2004-07-24T20:41:27Z");
        assert_eq!(first.stop, at("2004-07-25T02:13:52Z"));
        assert_eq!(first.attributes["max_frequency_khz"], json!(550.1));
    }

    #[test]
    fn the_nancay_emissions_get_the_day_of_their_session() {
        let emissions = kept_events("jupiter-decametric-emissions-nancay-marques");
        assert_eq!(emissions.len(), 11_463);
        let io_b = emissions
            .iter()
            .filter(|emission| emission.attributes["source_type"] == json!("Io-B"))
            .count();
        assert_eq!(io_b, 1_393);
        let before_midnight = starting_at(&emissions, "1990-11-25T23:53:00Z");
        assert_eq!(before_midnight.attributes["observation_rank"], json!(69.0));
        assert_eq!(before_midnight.stop, at("1990-11-26T00:00:00Z"));
        assert!(
            emissions
                .iter()
                .all(|emission| emission.stop >= emission.start)
        );
    }

    #[test]
    fn the_plasmapause_lists_have_one_pass_per_orbit() {
        for (key, orbits, no_exit) in [
            ("van-allen-probe-a-plasmapause-emfisis", 3_531, 30),
            ("van-allen-probe-b-plasmapause-emfisis", 3_500, 0),
        ] {
            let passes = kept_events(key);
            assert_eq!(passes.len(), orbits);
            let stayed = passes
                .iter()
                .filter(|pass| pass.attributes.contains_key("no_exit"))
                .count();
            assert_eq!(stayed, no_exit);
        }
        let probe_a = kept_events("van-allen-probe-a-plasmapause-emfisis");
        let first = starting_at(&probe_a, "2012-09-14T20:38:28.5Z");
        assert_eq!(first.stop, at("2012-09-14T22:53:09.9Z"));
    }

    #[test]
    fn the_jupiter_crossings_follow_the_mp_and_bs_sheets() {
        let magnetopause = kept_events("jupiter-magnetopause-all-missions-fuller");
        let bow_shock = kept_events("jupiter-bow-shock-all-missions-fuller");
        assert_eq!((magnetopause.len(), bow_shock.len()), (1_217, 485));
        let first = starting_at(&magnetopause, "1973-11-27T19:53:00Z");
        assert_eq!(first.attributes["spacecraft"], json!("Pioneer 10"));
        let last = starting_at(&bow_shock, "2026-11-04T00:58:00Z");
        assert_eq!(last.attributes["to"], json!("magnetosheath"));
        assert!(
            magnetopause
                .iter()
                .chain(&bow_shock)
                .all(|crossing| crossing.stop == crossing.start)
        );
    }

    #[test]
    fn the_smc_events_mark_the_authors_5_hour_subset() {
        let events = kept_events("steady-magnetospheric-convection-kissinger");
        assert_eq!(events.len(), 3_444);
        let long = events
            .iter()
            .filter(|event| event.attributes.contains_key("in_5h_list"))
            .count();
        assert_eq!(long, 314);
        let missing = starting_at(&events, "2013-08-05T00:38:00Z");
        assert!(!missing.attributes.contains_key("in_5h_list"));
    }

    #[test]
    fn the_sawtooth_onsets_get_days_in_order() {
        let events = kept_events("sawtooth-events-dimarco");
        let onsets = kept_events("sawtooth-onsets-dimarco");
        assert_eq!((events.len(), onsets.len()), (81, 314));
        let flagged = events
            .iter()
            .filter(|event| event.attributes.contains_key("onsets_past_end_date"))
            .count();
        assert_eq!(flagged, 2);
        let crossing = starting_at(&events, "2008-08-18T11:38:00Z");
        assert_eq!(crossing.stop, at("2008-08-18T17:53:00Z"));
        let next_day = starting_at(&onsets, "2013-03-30T01:34:00Z");
        assert_eq!(next_day.attributes["tooth"], json!(3.0));
    }

    #[test]
    fn the_risrn_patches_are_the_ren2018_table_once_each() {
        let patches = kept_events("polar-cap-patches-risrn-lamarche");
        assert_eq!(patches.len(), 11_998, "12,007 rows, 9 repeated");
        let first = starting_at(&patches, "2009-08-26T07:35:26Z");
        assert_eq!(first.attributes["peak_time"], json!("2009-08-26T07:56:52Z"));
        assert_eq!(first.attributes["peak_log10_density"], json!(11.012));
        assert!(patches.iter().all(|patch| patch.stop > patch.start));
    }

    #[test]
    fn the_gold_bubble_detections_are_the_figshare_rows() {
        for (key, rows) in [
            ("gold-plasma-bubbles-equator-adkins", 29_537),
            ("gold-plasma-bubbles-north-eia-adkins", 26_714),
            ("gold-plasma-bubbles-south-eia-adkins", 24_913),
        ] {
            assert_eq!(kept_events(key).len(), rows);
        }
        let equator = kept_events("gold-plasma-bubbles-equator-adkins");
        let first = starting_at(&equator, "2018-10-05T20:10:00Z");
        assert_eq!(first.stop, at("2018-10-05T20:25:00Z"));
        let after_midnight = starting_at(&equator, "2019-03-17T00:10:00Z");
        assert_eq!(
            after_midnight.stop, after_midnight.start,
            "2410 on day 75 of 2019"
        );
    }

    #[test]
    fn the_ground_level_enhancements_are_numbered_1_to_77() {
        let gles = kept_events("ground-level-enhancements-nmdb");
        assert_eq!(gles.len(), 77);
        let numbers: std::collections::BTreeSet<i64> = gles
            .iter()
            .map(|gle| gle.attributes["gle"].as_f64().unwrap() as i64)
            .collect();
        assert_eq!(numbers, (1..=77).collect());
        let january_2005 = starting_at(&gles, "2005-01-20T06:51:00Z");
        assert_eq!(january_2005.attributes["gle"], json!(69.0));
    }

    #[test]
    fn the_spearhead_forbush_entries_are_the_zenodo_rows_once_each() {
        let entries = kept_events("forbush-decreases-spearhead-dumbovic");
        assert_eq!(entries.len(), 1_209, "1,261 rows, 52 repeated");
        let optimal = entries
            .iter()
            .filter(|entry| entry.attributes["borders"] == json!("optimal"))
            .count();
        assert_eq!(optimal, 504);
        let first = starting_at(&entries, "1975-01-07T00:00:00Z");
        assert_eq!(first.attributes["spacecraft"], json!("Helios1"));
        assert!(entries.iter().all(|entry| entry.stop > entry.start));
    }

    #[test]
    fn the_rhessi_flares_are_nasas_final_list() {
        let flares = kept_events("rhessi-flares");
        assert_eq!(flares.len(), 104_036, "the file's own total");
        let overflowed = flares
            .iter()
            .filter(|flare| flare.attributes.contains_key("overflowed_counts"))
            .count();
        assert_eq!(overflowed, 74);
        let merged = starting_at(&flares, "2002-03-14T01:29:00Z");
        assert!(!merged.attributes.contains_key("total_counts"));
        assert_eq!(merged.attributes["duration_s"], json!(1572.0));
        let past_midnight = starting_at(&flares, "2003-05-27T23:03:24Z");
        assert_eq!(past_midnight.stop, at("2003-05-28T00:06:48Z"));
    }

    #[test]
    fn the_gbm_flares_are_the_listed_total() {
        let flares = kept_events("fermi-gbm-flares");
        assert_eq!(flares.len(), 14_384, "the file's own total");
        let first = starting_at(&flares, "2008-11-02T20:14:55Z");
        assert_eq!(first.attributes["sunward_detectors"], json!("n0 n3 n6 n1"));
        let triggered = flares
            .iter()
            .filter(|flare| flare.attributes.contains_key("trigger"))
            .count();
        assert_eq!(triggered, 2_503);
    }

    #[test]
    fn the_rosetta_density_increases_are_the_zenodo_rows_once_each() {
        let increases = kept_events("rosetta-density-increases-goetz");
        assert_eq!(increases.len(), 46_941, "47,063 rows, 122 repeated");
        let first = starting_at(&increases, "2015-10-15T12:17:28Z");
        assert_eq!(first.attributes["peak_time"], json!("2015-10-15T12:17:38Z"));
        assert_eq!(
            first.attributes["b_peak_time"],
            json!("2015-10-15T12:17:55Z")
        );
    }

    #[test]
    fn the_oliveira_shocks_find_their_ground_onset_on_the_next_day() {
        let shocks = kept_events("ip-shocks-oliveira");
        assert_eq!(shocks.len(), 650);
        let late = starting_at(&shocks, "1995-04-17T23:33:00Z");
        assert_eq!(
            late.attributes["ground_onset_time"],
            json!("1995-04-18T00:28:00Z")
        );
        let first = starting_at(&shocks, "1995-01-01T19:35:00Z");
        assert_eq!(first.attributes["min_smr_nt"], json!(10.3), "no stray x");
        assert_eq!(first.attributes["monitor"], json!("Wind"));
    }

    #[test]
    fn the_sidc_tables_turn_julian_days_into_times() {
        let flares = sidc_table(
            include_str!("../../tests/fixtures/relay/literature_sidc_flares.csv"),
            "start_time end_time",
        )
        .unwrap();
        let flare = starting_at(&flares, "2024-03-25T14:56:00Z");
        assert_eq!(flare.id, "SIDC_Flare_185_2024-03-25T15:01:00Z");
        assert_eq!(flare.stop, at("2024-03-25T15:07:00Z"));
        assert_eq!(flare.attributes["peak_time"], json!("2024-03-25T15:01:00Z"));
        assert_eq!(flare.attributes["class"], json!("C7.8"));
        assert!(!flare.attributes.contains_key("start_time"));
    }

    #[test]
    fn an_icme_that_never_arrived_or_arrived_before_leaving_is_its_departure() {
        let icmes = sidc_table(
            include_str!("../../tests/fixtures/relay/literature_sidc_icme_arrivals.csv"),
            "departure_time arrival",
        )
        .unwrap();
        let arrived = starting_at(&icmes, "2013-05-12T00:12:00Z");
        assert_eq!(arrived.stop, at("2013-05-15T08:00:00Z"));
        let never = starting_at(&icmes, "2026-10-20T08:00:00Z");
        assert_eq!(never.stop, never.start);
        assert_eq!(never.attributes["observed_speed_km_s"], json!(-1.0));
        let backwards = starting_at(&icmes, "2013-10-28T02:12:00Z");
        assert_eq!(backwards.stop, backwards.start);
        assert_eq!(
            backwards.attributes["arrival_time"],
            json!("2012-10-30T11:00:00Z")
        );
    }

    #[test]
    fn the_noaa_proton_events_split_a_row_that_holds_two() {
        let events = noaa_proton_events(
            include_str!("../../tests/fixtures/relay/literature_noaa_proton_events.html"),
            "",
        )
        .unwrap();
        assert_eq!(events.len(), 8, "7 rows, one of them holding two events");
        let ids: std::collections::HashSet<_> = events.iter().map(|event| &event.id).collect();
        assert_eq!(ids.len(), 8, "two events begin on 2014-01-06 at 09:15");
        let typo = starting_at(&events, "1979-07-07T00:15:00Z");
        assert_eq!(
            typo.stop,
            at("1979-07-07T10:10:00Z"),
            "07/07/1010 for 07/07 1010"
        );
        let first = starting_at(&events, "1976-04-30T21:20:00Z");
        assert_eq!(first.stop, at("1976-05-01T17:00:00Z"));
        assert_eq!(first.attributes["peak_flux_pfu"], json!(12.0));
        assert!(!first.attributes.contains_key("type_ii"), "N/A is no value");
        let second_of_row = starting_at(&events, "2024-02-09T15:30:00Z");
        assert_eq!(
            second_of_row.attributes["location"],
            json!("Beyond SW limb")
        );
        assert_eq!(second_of_row.attributes["type_iv"], json!("Yes"));
    }

    #[test]
    fn the_kept_tables_of_the_december_16_hunt_read_whole() {
        let counts = [
            ("themis-magnetopause-staples", 29_141),
            ("mars-bow-shock-garnier-maven", 3_837),
            ("mars-bow-shock-garnier-mex", 11_820),
            ("mars-bow-shock-garnier-mgs", 544),
            ("omega-bands-partamies", 437),
            ("cluster-slams-bergman", 1_736),
            ("cluster-slams-near-bow-shock-bergman", 752),
            ("mms-edrs-lenouvel", 72),
            ("maven-unstable-icb-halekas", 978),
            ("juno-waves-emissions-boudouma", 10_485),
            ("solo-rpw-type-iii-pesini", 15_934),
            ("saturn-narrowband-5khz-wu", 2_166),
            ("saturn-narrowband-20khz-wu", 1_159),
            ("norp-bursts-white", 4_239),
            ("messenger-crossings-hollman", 31_408),
            ("mercury-substorms-cushen", 524),
            ("maven-shocks-fruchtman", 3_845),
            ("psp-solo-hss-jegadeeshbabu", 115),
            ("mex-heavy-pickup-ions-dong", 1_507),
            ("soler-sep", 291),
            ("soler-flares", 367),
            ("soler-cmes", 231),
            ("cme-arrivals-nedal", 1_684),
            ("rbsp-plumes-hartley", 1_740),
            ("ribbondb-kazachenko", 3_135),
            ("aia-filament-eruptions-mccauley", 977),
            ("cosee-cat-warmuth", 303),
            ("sml-substorm-onsets-mcpherron", 314_560),
            ("e-callisto-bursts", 18_920),
            ("forbush-decreases-izmiran-feid", 8_317),
            ("seeds-lasco-cmes", 79_237),
            ("seeds-cor2-a-cmes", 46_269),
            ("seeds-cor2-b-cmes", 9_880),
            ("tracers-cusp-passes-halekas", 149),
            ("tracers-two-point-cusp-halekas", 92),
            ("elfin-dropouts-shen", 145),
            ("substorms-2015-2020-kumar", 6053),
            ("quasi-periodic-substorm-onsets-dimarco", 5530),
            ("swarm-a-emic-may-2024-bozoki", 151),
            ("swarm-b-emic-may-2024-bozoki", 184),
            ("mercury-bow-shock-inbound-zhong", 4041),
            ("mercury-bow-shock-outbound-zhong", 4043),
            ("mercury-magnetopause-inbound-zhong", 4054),
            ("mercury-magnetopause-outbound-zhong", 4054),
            ("mercury-bow-shock-pump", 13502),
            ("themis-magnetopause-shue", 1397),
            ("artemis-thin-current-sheets-kamaletdinov", 452),
            ("sep-helios-kartavykh", 144),
            ("stereo-cme-masses-kay", 1416),
            ("stereo-cme-deprojected-masses-kay", 457),
            ("stereo-cme-gcs-masses-kay", 340),
            ("dh-type-ii-wind-stereo-mohan", 163),
            ("dh-type-iii-flares-mohan", 538),
            ("flares-without-dh-type-iii-mohan", 196),
            ("s-type-iii-bursts-mohan", 26),
            ("psp-switchbacks-huang", 6397),
            ("psp-near-sun-switchbacks-li", 4971),
            ("coronal-jets-solar-jet-hunter", 883),
            ("swpc-radio-sweeps", 61_579),
            ("swpc-halpha-flares", 41_318),
            ("swpc-filament-disappearances", 3_300),
            ("swpc-fixed-frequency-bursts", 56_765),
            ("swpc-radio-noise-storms", 2_463),
            ("swpc-sxi-flares", 3_923),
            ("mms-dayside-edrs-webster", 32),
            ("mms-edr-xlines-wang", 16),
            ("mms-edr-nulls-fu", 12),
        ];
        for (key, count) in counts {
            assert_eq!(kept_events(key).len(), count, "{key}");
        }
        let omegas = kept_events("omega-bands-partamies");
        let over_midnight = starting_at(&omegas, "1999-03-13T23:58:00Z");
        assert_eq!(over_midnight.stop, at("1999-03-14T00:07:00Z"));
        let typo = starting_at(&omegas, "1999-01-27T01:45:00Z");
        assert_eq!(
            typo.attributes["peak_time"],
            json!("1999-01-27T00:49:00Z"),
            "a peak before its start stays on its day when the event does not cross midnight"
        );
        let norp = kept_events("norp-bursts-white");
        let late = starting_at(&norp, "2025-12-28T23:56:04Z");
        assert_eq!(
            late.stop,
            at("2025-12-29T00:13:21Z"),
            "the end is on the next day"
        );
        let early = starting_at(&norp, "2025-12-07T23:56:04Z");
        assert_eq!(
            early.attributes["peak_time"],
            json!("2025-12-08T00:14:22Z"),
            "the start is on the day before its maximum"
        );
        let slams = kept_events("cluster-slams-bergman");
        let first = starting_at(&slams, "2002-01-05T02:38:17.47Z");
        assert_eq!(first.stop, at("2002-01-05T02:38:20.37Z"));
        let bursts = kept_events("e-callisto-bursts");
        let backwards = starting_at(&bursts, "2021-05-06T14:58:00Z");
        assert_eq!(backwards.stop, backwards.start, "14:58-14:53 is a typo");
        assert_eq!(backwards.attributes["end_as_written"], json!("14:53"));
        let misdated = starting_at(&bursts, "2026-02-26T15:18:00Z");
        assert_eq!(
            misdated.attributes["type"],
            json!("III/1"),
            "26200226, in February 2026's file"
        );
        let xlines = kept_events("mms-edr-xlines-wang");
        let second = starting_at(&xlines, "2015-10-16T10:33:30Z");
        assert_eq!(second.attributes["x_gsm_re"], json!(9.23), "printed 9..23");
        assert_eq!(second.attributes["webster_event"], json!("A02"));
    }

    /// Real lines of NOAA's SID reports, 1970-2013, and the 1984 file's next lines.
    const SID_LINES: &str =
        "40   700101  0647 0740 0718              33        BR16              MA         \r
40   700101  1328 1415                    *        OM                TR         \r
40   700102  0944 0948D0948          1+           2                  A17        \r
40   700102  1451 1505 1454 S 1-                  3                  MC         \r
40   700103  1914 1933 1916                    08  WI13              BO         \r
40   700103  1914 1933 1924                    04  WI13              BO         \r
40   700121  2340 0000 2345              16                          KA         \r
40   700121  2340 0000 2345              16                          KA         \r
40   110301  1638      1649                 3+    ML25               A125       \r
\u{1c}
40   840113  0102 0119 0109            - 36                          LT         \r
";

    fn sid_starting(items: &[Item], start: &str) -> Vec<Item> {
        items
            .iter()
            .filter(|item| item.start == at(start))
            .cloned()
            .collect()
    }

    #[test]
    fn a_sid_phase_anomaly_is_one_station_report_with_its_signed_shift() {
        let items = sid_reports(SID_LINES, "spa").unwrap();
        assert_eq!(items.len(), 3, "the two KA lines are one, `*` is no data");
        let first = &sid_starting(&items, "1970-01-01T06:47:00Z")[0];
        assert_eq!(first.stop, at("1970-01-01T07:40:00Z"));
        assert_eq!(first.attributes["peak_time"], json!("1970-01-01T07:18:00Z"));
        assert_eq!(first.attributes["phase_shift_deg"], json!(33));
        assert_eq!(first.attributes["transmitter"], json!("BR16"));
        assert_eq!(first.attributes["station"], json!("MA"));
        assert!(!first.attributes.contains_key("report"));
        let split_sign = &sid_starting(&items, "1984-01-13T01:02:00Z")[0];
        assert_eq!(split_sign.attributes["phase_shift_deg"], json!(-36));
        let midnight = &sid_starting(&items, "1970-01-21T23:40:00Z")[0];
        assert_eq!(midnight.stop, at("1970-01-22T00:00:00Z"));
    }

    #[test]
    fn a_sid_list_holds_only_its_kind_with_the_kinds_own_columns() {
        let fadeouts = sid_reports(SID_LINES, "swf").unwrap();
        assert_eq!(fadeouts.len(), 1);
        let fadeout = &fadeouts[0].attributes;
        assert_eq!(fadeout["dropout"], json!("S"));
        assert_eq!(fadeout["importance"], json!("1-"));
        assert_eq!(fadeout["definiteness"], json!(3));
        let atmospherics = sid_reports(SID_LINES, "sea").unwrap();
        assert_eq!(atmospherics[0].attributes["end_qualifier"], json!("after"));
        assert_eq!(atmospherics[0].attributes["importance"], json!("1+"));
    }

    #[test]
    fn sid_reports_sharing_a_time_and_station_get_numbered_ids() {
        let deviations = sid_reports(SID_LINES, "sfd").unwrap();
        assert_eq!(deviations.len(), 2);
        assert_eq!(deviations[0].id, "19700103-1914-BO-WI13");
        assert_eq!(deviations[1].id, "19700103-1914-BO-WI13-2");
        assert_eq!(deviations[0].attributes["frequency_shift_hz"], json!(0.8));
    }

    #[test]
    fn a_shifted_sid_line_keeps_its_text_and_what_still_reads() {
        let enhancements = sid_reports(SID_LINES, "ses").unwrap();
        let shifted = &enhancements[0];
        assert_eq!(shifted.stop, shifted.start, "no end time");
        assert_eq!(shifted.attributes["importance"], json!("3+"));
        assert!(
            !shifted.attributes.contains_key("transmitter"),
            "`L25 ` is cut"
        );
        assert!(
            !shifted.attributes.contains_key("definiteness"),
            "`M` is not 0-5"
        );
        assert_eq!(
            shifted.attributes["report"],
            json!("40   110301  1638      1649                 3+    ML25               A125")
        );
    }

    #[test]
    fn the_sid_lists_read_1969_to_2014_without_the_2010_file_2010b_holds() {
        let Files::Together(urls) = sid_list("spa").files else {
            panic!("the SID files are read together");
        };
        assert_eq!(urls.len(), 46);
        assert!(urls[0].ends_with("sid-report_1969.txt"));
        assert!(urls.iter().any(|url| url.ends_with("sid-report_2010b.txt")));
        assert!(!urls.iter().any(|url| url.ends_with("sid-report_2010.txt")));
        assert!(urls[45].ends_with("sid-report_2014b.txt"));
        let parts: Vec<_> = LISTS
            .iter()
            .filter(|list| list.key.starts_with("noaa-sid-"))
            .map(|list| list.part)
            .collect();
        assert_eq!(parts, ["swf", "scna", "sea", "spa", "ses", "sfd"]);
    }

    /// Real lines of the 1958, 1966 and 1968 SID files.
    const SID_EARLY_LINES: &str =
        "40   580301  0120 0154      SL 31+OK AN                                         \r
40   580302  1138 1214U1144    2   3    PU HO                                   \r
40   660114  1904 2010 1930                      5BO(CYZ80-150,NSS88-95, 1849   \r
40   660114  1904 2010 1930            35        1BO(NPM26-35)           2128   \r
40   660114 K1904 2010 1930                       NAA18-20,NPG18-18),           \r
40   680101                                       G18-158)                      \r
40   680101  0331 0432 0337 SL2                  5MA GH CA TO HK         0331E  \r
40   680101  2340 0010 2345              99      5MA                            \r
";

    #[test]
    fn an_early_sid_report_keeps_its_times_and_its_line() {
        let items = sid_early_reports(SID_EARLY_LINES, "").unwrap();
        assert_eq!(items.len(), 6, "the K line joins, the timeless line is out");
        let first = &items[0];
        assert_eq!(first.start, at("1958-03-01T01:20:00Z"));
        assert_eq!(first.stop, at("1958-03-01T01:54:00Z"));
        assert!(
            !first.attributes.contains_key("kind"),
            "no kind before 1965"
        );
        assert_eq!(
            first.attributes["report"],
            json!("40   580301  0120 0154      SL 31+OK AN")
        );
        assert_eq!(items[1].attributes["end_qualifier"], json!("uncertain"));
        assert_eq!(
            items[1].attributes["peak_time"],
            json!("1958-03-02T11:44:00Z")
        );
        let midnight = &items[5];
        assert_eq!(midnight.stop, at("1968-01-02T00:10:00Z"));
        assert_eq!(midnight.attributes["kind"], json!("spa"));
        assert_eq!(items[4].attributes["kind"], json!("swf"));
    }

    #[test]
    fn an_early_sid_k_line_joins_the_first_report_of_its_times() {
        let items = sid_early_reports(SID_EARLY_LINES, "").unwrap();
        let (first, second) = (&items[2], &items[3]);
        assert_eq!(first.id, "19660114-1904");
        assert_eq!(second.id, "19660114-1904-2");
        assert_eq!(
            first.attributes["report"],
            json!(
                "40   660114  1904 2010 1930                      5BO(CYZ80-150,NSS88-95, 1849\n\
                 40   660114 K1904 2010 1930                       NAA18-20,NPG18-18),"
            )
        );
        assert!(
            !first.attributes.contains_key("kind"),
            "col 46 is not a kind"
        );
        assert_eq!(second.attributes["kind"], json!("spa"));
    }

    /// Real lines of Yermolaev's 2000 file, and an uncertain one.
    const YERMOLAEV_LINES: &str = "SWfast  2000   1  1  1  0    1  2000   8  1  8  7  176   176\r
IS      2000  10  1 10  6  223  2000  10  1 10  6  223     1\r
CIR     2000  10  1 10 15  232  2000  12  1 12  0  265    34\r
CIR?    2000  27  1 27  5  630  2000  27  1 27 23  648    19\r
\u{1c}
SWslow  2000 364 12 29  2 8715  2000 366 12 31 23 8784    70\r
";

    #[test]
    fn a_yermolaev_interval_runs_to_the_end_of_its_last_hour() {
        let cirs = yermolaev_types(YERMOLAEV_LINES, "CIR").unwrap();
        assert_eq!(cirs.len(), 2);
        assert_eq!(cirs[0].start, at("2000-01-10T15:00:00Z"));
        assert_eq!(cirs[0].stop, at("2000-01-12T01:00:00Z"));
        assert_eq!(cirs[0].id, "2000-010-15");
        assert!(!cirs[0].attributes.contains_key("uncertain"));
        assert_eq!(cirs[1].attributes["uncertain"], json!(true));
        let shocks = yermolaev_types(YERMOLAEV_LINES, "IS").unwrap();
        assert_eq!(shocks[0].stop, at("2000-01-10T07:00:00Z"), "one hour");
        let slow = yermolaev_types(YERMOLAEV_LINES, "SWslow").unwrap();
        assert_eq!(slow[0].stop, at("2001-01-01T00:00:00Z"));
        assert!(yermolaev_types("MC 2000 1 1\n", "MC").is_err());
    }

    /// The header and real rows of the Wind crossing file, cut after the position.
    const WIND_ROWS: &str = "pass_id,sc_direction,time,crossing_direction,x,y,z,rho
6,in,1996-01-12 15:05:51.000,in,3.3260553533217094,18.56889408706548,1.8137525114343696,18.65
30,out,1999-01-19 10:00:57.000,out,-13.896292021193355,-13.745855044373217,14.626146033048311,20.07
";

    #[test]
    fn a_wind_crossing_is_a_moment_with_its_leg_and_position() {
        let crossings = wind_bow_shock(WIND_ROWS, "").unwrap();
        let first = &crossings[0];
        assert_eq!(first.start, at("1996-01-12T15:05:51Z"));
        assert_eq!(first.stop, first.start);
        assert_eq!(first.attributes["pass"], json!(6));
        assert_eq!(first.attributes["leg"], json!("inbound"));
        assert_eq!(first.attributes["crossing"], json!("entry"));
        assert_eq!(first.attributes["x_gsm_re"], json!(3.33));
        assert!(!first.attributes.contains_key("tail"));
        let tail = &crossings[1];
        assert_eq!(tail.attributes["leg"], json!("outbound"));
        assert_eq!(tail.attributes["crossing"], json!("exit"));
        assert_eq!(tail.attributes["tail"], json!(true));
    }

    fn sid_list(part: &str) -> List {
        LISTS
            .iter()
            .find(|list| list.key == format!("noaa-sid-{part}"))
            .cloned()
            .unwrap()
    }

    #[test]
    fn every_list_has_a_unique_key_and_says_whom_to_cite() {
        let mut keys: Vec<_> = lists().map(|list| list.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), lists().count());
        assert!(
            lists().all(|list| list.credit.contains("doi.org") || list.credit.contains("http"))
        );
    }
}

#[cfg(test)]
mod lpp_run_tests {
    use super::*;

    #[test]
    fn our_mms_region_lists_say_first_they_are_our_run() {
        let ours = LISTS
            .iter()
            .filter(|list| list.key.ends_with("-olshevsky-lpp"));
        assert_eq!(ours.clone().count(), 4);
        for list in ours {
            assert!(
                list.about
                    .starts_with("Our version, not the authors' catalogue")
            );
            assert!(list.about.contains("2026-11-16"));
        }
    }
}
