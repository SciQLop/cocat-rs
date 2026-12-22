//! The release gate's check of the remote lists: each one downloaded and read through the
//! relay's own client, as a run on the server does, and its event count compared with the
//! one expected. A list read only with curl, or from a file saved by hand, can pass every
//! other test and still never reach the server (the Cluster lists of 0.13.13: OSF's download
//! link redirects to another host, which the relay does not follow).
//!
//! Run before every release, with the network:
//! `cargo test -p cocat-server --lib remote_lists_read_through_the_relay_client -- --ignored --nocapture`
//! Set `COCAT_LISTS` to a key prefix (`noaa-sid-`) to check only the lists it starts.
//!
//! A new remote list needs its count here, or `every_remote_list_has_an_expected_count` fails.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::{Files, LISTS, Web, events, texts};

/// What a list's count must be: the deposit's own (a versioned file never changes), or at
/// least the count seen when it was added, for a source that keeps adding events.
#[derive(Clone, Copy, Debug)]
enum Count {
    Exact(usize),
    AtLeast(usize),
}

use Count::{AtLeast, Exact};

/// How long one list may take: well over a slow download, under the relay's patient retries,
/// which would only hide a provider that is down.
const LIST_TIMEOUT: Duration = Duration::from_secs(180);

const EXPECTED: [(&str, Count); 149] = [
    ("juno-magnetopause", Exact(243)),
    ("juno-bow-shock", Exact(75)),
    ("cassini-magnetopause", Exact(2123)),
    ("cassini-bow-shock", Exact(1249)),
    ("messenger-bow-shock-in", Exact(4064)),
    ("messenger-bow-shock-out", Exact(4063)),
    ("messenger-magnetopause-in", Exact(4075)),
    ("messenger-magnetopause-out", Exact(4075)),
    ("wind-akr-bursts", Exact(9031)),
    ("sbcross-sector-boundary-crossings", Exact(1076)),
    ("wso-hcs-tilt", AtLeast(661)),
    ("geotail-bbfs-devanandan", Exact(2186)),
    ("pdbm-cme-icme-pairs", Exact(213)),
    ("isolated-substorms-nair", Exact(2374)),
    ("sophie-ept80-substorm-phases", Exact(235120)),
    ("sophie-m-substorm-phases", Exact(47159)),
    ("refined-magnetopause-crossings-klingenstein", Exact(41965)),
    ("mms-sitl-selections", AtLeast(126525)),
    ("helcats-linkcat", Exact(126)),
    ("sharp-mms", AtLeast(2797)),
    ("sharp-cluster", AtLeast(472)),
    ("sharp-maven", AtLeast(1660)),
    ("sharp-vex", AtLeast(776)),
    ("sharp-themis-b", AtLeast(210)),
    ("sharp-themis-c", AtLeast(197)),
    ("ipshocks", Exact(2336)),
    ("istp-clouds", Exact(65)),
    ("istp-shocks", Exact(212)),
    ("istp-high-speed-streams", Exact(91)),
    ("istp-low-speed-streams", Exact(61)),
    ("istp-interaction-regions", Exact(99)),
    ("istp-sector-boundaries", Exact(238)),
    ("istp-bz-north", Exact(237)),
    ("istp-bz-south", Exact(326)),
    ("istp-ey-changes", Exact(274)),
    ("istp-miscellaneous", Exact(227)),
    ("wind-current-sheet-exhausts", Exact(3374)),
    ("artemis-magnetopause", Exact(898)),
    ("magnetopause-wang", Exact(15085)),
    ("carrington-1859-aurora", Exact(269)),
    ("helcats-higeocat", Exact(1459)),
    ("cfa-wind", AtLeast(621)),
    ("cfa-ace", AtLeast(233)),
    ("cfa-dscovr", AtLeast(11)),
    ("fluxropes-wind", AtLeast(74241)),
    ("fluxropes-ace", AtLeast(49802)),
    ("fluxropes-ulysses", AtLeast(24119)),
    ("fluxropes-psp", AtLeast(34514)),
    ("cdaweb-bow-shocks", Exact(13486)),
    ("cdaweb-magnetopause-omni", Exact(8636)),
    ("stereo-icmes", AtLeast(465)),
    ("stereo-sirs", AtLeast(842)),
    ("stereo-shocks", AtLeast(745)),
    ("stereo-seps", AtLeast(106)),
    ("icme-multicatalog", Exact(2003)),
    ("llamaice", Exact(396)),
    ("llamaice-richardson-cane", Exact(306)),
    ("llamaice-jian", Exact(229)),
    ("llamaice-lepping", Exact(102)),
    ("llamaice-wind", Exact(214)),
    ("llamaice-cdaw", Exact(59)),
    ("llamaice-dreams", Exact(292)),
    ("swarm-a-emic-waves", Exact(69931)),
    ("swarm-b-emic-waves", Exact(53337)),
    ("swarm-c-emic-waves", Exact(73163)),
    ("cluster-magnetosheath-poppelwerth", Exact(2233)),
    ("cluster-jets-plaschke", Exact(1408)),
    ("cluster-jets-archer", Exact(2771)),
    ("cluster-jets-koller", Exact(864)),
    ("maven-magnetosheath-jets-du", Exact(91965)),
    ("mms-dayside-solar-wind-toy-edens", Exact(19576)),
    ("mms-dayside-ion-foreshock-toy-edens", Exact(10993)),
    ("mms-dayside-magnetosheath-toy-edens", Exact(12767)),
    ("mms-dayside-magnetosphere-toy-edens", Exact(8055)),
    ("solar-wind-structure-cme-richardson", AtLeast(1031)),
    (
        "solar-wind-structure-corotating-streams-richardson",
        AtLeast(2148),
    ),
    ("solar-wind-structure-slow-wind-richardson", AtLeast(2443)),
    ("solar-wind-structure-unclear-richardson", AtLeast(349)),
    ("bow-shock-double-star-tc1-nguyen", Exact(846)),
    ("bow-shock-cluster-3-nguyen", Exact(2005)),
    ("bow-shock-themis-a-nguyen", Exact(1590)),
    ("bow-shock-themis-b-nguyen", Exact(1030)),
    ("bow-shock-themis-c-nguyen", Exact(1238)),
    ("bow-shock-themis-d-nguyen", Exact(1520)),
    ("bow-shock-themis-e-nguyen", Exact(1511)),
    ("magnetopause-double-star-tc1-nguyen", Exact(931)),
    ("magnetopause-cluster-1-nguyen", Exact(1813)),
    ("magnetopause-cluster-3-nguyen", Exact(1534)),
    ("magnetopause-themis-a-nguyen", Exact(2824)),
    ("magnetopause-themis-b-nguyen", Exact(373)),
    ("magnetopause-themis-c-nguyen", Exact(658)),
    ("magnetopause-themis-d-nguyen", Exact(2020)),
    ("magnetopause-themis-e-nguyen", Exact(2726)),
    ("magnetopause-flows-mms-nguyen", Exact(1511)),
    ("magnetopause-flows-double-star-tc1-nguyen", Exact(806)),
    ("magnetopause-flows-themis-a-nguyen", Exact(5245)),
    ("magnetopause-flows-themis-b-nguyen", Exact(455)),
    ("magnetopause-flows-themis-c-nguyen", Exact(1682)),
    ("magnetopause-flows-themis-d-nguyen", Exact(3724)),
    ("magnetopause-flows-themis-e-nguyen", Exact(5131)),
    ("soda-shocks-psp", AtLeast(88)),
    ("soda-shocks-solar-orbiter", AtLeast(171)),
    ("soda-shocks-stereo-a", AtLeast(288)),
    ("lassos-icmes-helios", AtLeast(95)),
    ("lassos-icmes-messenger", AtLeast(87)),
    ("lassos-icmes-psp", AtLeast(56)),
    ("lassos-icmes-solar-orbiter", AtLeast(71)),
    ("lassos-icmes-stereo", AtLeast(334)),
    ("tums-earth-slams", AtLeast(1858)),
    ("tums-earth-hfa", AtLeast(393)),
    ("tums-earth-hfa-eof", AtLeast(140)),
    ("tums-earth-shfa", AtLeast(174)),
    ("tums-earth-fc", AtLeast(37)),
    ("tums-earth-fb", AtLeast(19)),
    ("tums-earth-caviton", AtLeast(99)),
    ("tums-earth-dh", AtLeast(93)),
    ("tums-earth-unknown", AtLeast(235)),
    ("tums-mars-slams", AtLeast(20689)),
    ("tums-mars-hfa", AtLeast(74)),
    ("tums-mars-other", AtLeast(12)),
    ("tums-mercury-slams", AtLeast(413)),
    ("tums-mercury-hfa", AtLeast(10)),
    ("tums-venus-fc", AtLeast(15)),
    ("tums-venus-hfa", AtLeast(7)),
    ("tums-venus-other", AtLeast(2)),
    ("tums-saturn-hfa", AtLeast(17)),
    ("tums-jupiter-other", AtLeast(2)),
    ("noaa-solar-proton-events", AtLeast(320)),
    ("sidc-flares", AtLeast(8500)),
    ("sidc-cmes", AtLeast(790)),
    ("sidc-icme-arrivals", AtLeast(284)),
    ("noaa-sid-swf", Exact(26292)),
    ("noaa-sid-scna", Exact(1605)),
    ("noaa-sid-sea", Exact(34622)),
    ("noaa-sid-spa", Exact(98824)),
    ("noaa-sid-ses", Exact(134372)),
    ("noaa-sid-sfd", Exact(1812)),
    ("noaa-early-sid-1958-1968", Exact(14303)),
    ("wind-bow-shock-crossings-martinovic", Exact(644)),
    ("solar-wind-swslow-yermolaev", Exact(7838)),
    ("solar-wind-swfast-yermolaev", Exact(3430)),
    ("solar-wind-hcs-yermolaev", Exact(3294)),
    ("solar-wind-cir-yermolaev", Exact(1517)),
    ("solar-wind-rare-yermolaev", Exact(94)),
    ("solar-wind-sheath-yermolaev", Exact(1090)),
    ("solar-wind-ejecta-yermolaev", Exact(1885)),
    ("solar-wind-mc-yermolaev", Exact(249)),
    ("solar-wind-shock-yermolaev", Exact(2340)),
    ("solar-wind-reverse-shock-yermolaev", Exact(1106)),
];

/// How many events a run publishes: rows a file repeats share their uuid and are one event.
fn published(events: &[cocat_core::model::EventRecord]) -> usize {
    let uuids: std::collections::HashSet<&str> =
        events.iter().map(|event| event.uuid.as_str()).collect();
    uuids.len()
}

fn is_remote(files: &Files) -> bool {
    !matches!(files, Files::Kept(_))
}

#[test]
fn every_remote_list_has_an_expected_count() {
    let expected: HashMap<&str, Count> = EXPECTED.into_iter().collect();
    assert_eq!(expected.len(), EXPECTED.len(), "a list is named twice");
    for list in LISTS.iter().filter(|list| is_remote(&list.files)) {
        assert!(
            expected.contains_key(list.key),
            "{} is remote but has no expected count in remote_check.rs",
            list.key
        );
    }
    for key in expected.keys() {
        let list = LISTS.iter().find(|list| list.key == *key);
        assert!(
            list.is_some_and(|list| is_remote(&list.files)),
            "{key} is not a remote list"
        );
    }
}

#[tokio::test]
#[ignore = "downloads every remote list: run with --ignored before a release"]
async fn remote_lists_read_through_the_relay_client() {
    let http = crate::relay::http_client().expect("the relay's client");
    let web = Web {
        http: &http,
        cache: None,
        hosts: Default::default(),
    };
    let expected: HashMap<&str, Count> = EXPECTED.into_iter().collect();
    let mut downloaded = HashMap::new();
    let mut failed = Vec::new();
    let prefix = std::env::var("COCAT_LISTS").unwrap_or_default();
    for list in LISTS
        .iter()
        .filter(|list| is_remote(&list.files) && list.key.starts_with(&prefix))
    {
        let begun = Instant::now();
        let read = tokio::time::timeout(LIST_TIMEOUT, texts(&web, &list.files, &mut downloaded))
            .await
            .map_err(|_| format!("no answer within {LIST_TIMEOUT:?}"))
            .and_then(|texts| texts)
            .and_then(|texts| events(list, &texts))
            .map(|events| published(&events));
        let verdict = match (read, expected[list.key]) {
            (Ok(count), Exact(want)) if count == want => Ok(count),
            (Ok(count), AtLeast(want)) if count >= want => Ok(count),
            (Ok(count), want) => Err(format!("{count} events, expected {want:?}")),
            (Err(error), _) => Err(error),
        };
        let seconds = begun.elapsed().as_secs_f64();
        match &verdict {
            Ok(count) => println!("ok     {} {count} [{seconds:.1}s]", list.key),
            Err(why) => println!("FAILED {} {why} [{seconds:.1}s]", list.key),
        }
        if let Err(why) = verdict {
            failed.push(format!("{}: {why}", list.key));
        }
    }
    assert!(
        failed.is_empty(),
        "{} remote lists failed:\n{}",
        failed.len(),
        failed.join("\n")
    );
}
