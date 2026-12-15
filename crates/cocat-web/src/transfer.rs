//! Files in and out of a project: the export of catalogues in a format, and what a file
//! brought in holds and will change.

use std::collections::BTreeSet;

use cocat_core::csv_table::{self, CsvError, CsvImport};
use cocat_core::hpevent::{self, HpEventError, HpEventImport};
use cocat_core::model::{
    self, CatalogueSummary, EventRecord, Member, ShapeAxis, WriteError, Written,
};
use cocat_core::rules::RuleError;
use cocat_core::tfcat::{self, TfcatError, TfcatImport};
use cocat_core::time::Timestamp;
use cocat_core::tscat_json::{self, TscatImport, TscatJsonError};
use cocat_core::votable::{self, Imported, VotableError};
use thiserror::Error;
use yrs::{ReadTxn, TransactionMut};

#[derive(Debug, Error)]
pub enum TransferError {
    #[error("this catalogue is no longer in the project")]
    NoCatalogue,
    #[error("the rule does not evaluate: {0}")]
    Rule(#[from] RuleError),
    #[error(transparent)]
    Votable(#[from] VotableError),
    #[error(transparent)]
    Tscat(#[from] TscatJsonError),
    #[error(transparent)]
    Tfcat(#[from] TfcatError),
    #[error(transparent)]
    Csv(#[from] CsvError),
    #[error(transparent)]
    HpEvent(#[from] HpEventError),
    #[error("cannot write the file: {0}")]
    Encoding(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Votable,
    TscatJson,
    Tfcat,
    Csv,
    /// SPASE's Heliophysics Event List: CDAWeb's and the STEREO Science Center's lists.
    HpEvent,
}

impl Format {
    pub const ALL: [Format; 5] = [
        Format::Votable,
        Format::TscatJson,
        Format::Tfcat,
        Format::Csv,
        Format::HpEvent,
    ];
    /// The formats the project's export offers for several catalogues.
    pub const MANY: [Format; 3] = [Format::Votable, Format::TscatJson, Format::Tfcat];

    pub fn label(self) -> &'static str {
        match self {
            Format::Votable => "VOTable (.xml)",
            Format::TscatJson => "tscat JSON (.json)",
            Format::Tfcat => "TFCat, radio time–frequency (.json)",
            Format::Csv => "CSV (.csv)",
            Format::HpEvent => "HPEvent list, SPASE (.txt)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Votable => "xml",
            Format::TscatJson | Format::Tfcat => "json",
            Format::Csv => "csv",
            Format::HpEvent => "txt",
        }
    }

    /// The file picker's filter: every format's extension and type, and VOTable's other
    /// spellings.
    pub fn accept() -> String {
        let kinds = Format::ALL
            .iter()
            .flat_map(|format| [format!(".{}", format.extension()), format.mime().to_owned()])
            .chain([".vot", ".votable", ".tsv", "text/xml"].map(str::to_owned));
        let mut seen = Vec::new();
        for kind in kinds {
            if !seen.contains(&kind) {
                seen.push(kind);
            }
        }
        seen.join(",")
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Votable => "application/x-votable+xml",
            Format::TscatJson | Format::Tfcat => "application/json",
            Format::Csv => "text/csv",
            Format::HpEvent => "text/plain",
        }
    }
}

/// The files an export makes, as (file name, content): one, except for TFCat, which holds
/// one catalogue per file.
pub fn files<T: ReadTxn>(
    txn: &T,
    uuids: &[String],
    format: Format,
    value_range: Option<(f64, f64)>,
) -> Result<Vec<(String, String)>, TransferError> {
    let groups: Vec<&[String]> = match format {
        Format::Tfcat => uuids.chunks(1).collect(),
        _ => vec![uuids],
    };
    groups
        .into_iter()
        .map(|uuids| {
            let names: Vec<String> = uuids
                .iter()
                .filter_map(|uuid| model::catalogue(txn, uuid).map(|found| found.name))
                .collect();
            let text = export(txn, uuids, format, value_range)?;
            Ok((file_name(&names, format), text))
        })
        .collect()
}

/// The shape axis of the first catalogue whose TFCat export needs a range of values from
/// the visitor, or `None` when none does.
pub fn needs_range<T: ReadTxn>(txn: &T, uuids: &[String]) -> Option<ShapeAxis> {
    uuids.iter().find_map(|uuid| {
        let catalogue = model::catalogue(txn, uuid)?;
        let members = model::catalogue_members(txn, uuid)?.ok()?;
        tfcat::needs_value_range(&events_of(&members)).then(|| tfcat::shape_axis(&catalogue))
    })
}

/// What a TFCat export of these catalogues says before it writes them: one line per
/// catalogue whose shapes TFCat does not know.
pub fn tfcat_warnings<T: ReadTxn>(txn: &T, uuids: &[String]) -> Vec<String> {
    uuids
        .iter()
        .filter_map(|uuid| model::catalogue(txn, uuid))
        .filter_map(|catalogue| tfcat::strictness_warning(&catalogue))
        .collect()
}

/// The range typed in two boxes: `None` when both are empty.
pub fn value_range(low: &str, high: &str) -> Result<Option<(f64, f64)>, String> {
    let refused = || "Give two numbers, the lowest first.".to_owned();
    match (low.trim(), high.trim()) {
        ("", "") => Ok(None),
        (low, high) => match (low.parse::<f64>(), high.parse::<f64>()) {
            (Ok(low), Ok(high)) if low < high => Ok(Some((low, high))),
            _ => Err(refused()),
        },
    }
}

/// The catalogues in one file. A smart catalogue exports its current members.
pub fn export<T: ReadTxn>(
    txn: &T,
    uuids: &[String],
    format: Format,
    value_range: Option<(f64, f64)>,
) -> Result<String, TransferError> {
    let mut exported = Vec::with_capacity(uuids.len());
    for uuid in uuids {
        let catalogue = model::catalogue(txn, uuid).ok_or(TransferError::NoCatalogue)?;
        let members = model::catalogue_members(txn, uuid).ok_or(TransferError::NoCatalogue)??;
        exported.push((catalogue, members));
    }
    let events: Vec<(&CatalogueSummary, Vec<EventRecord>)> = exported
        .iter()
        .map(|(catalogue, members)| (catalogue, events_of(members)))
        .collect();
    let pairs: Vec<(&CatalogueSummary, &[EventRecord])> = events
        .iter()
        .map(|(catalogue, events)| (*catalogue, events.as_slice()))
        .collect();
    match format {
        Format::Votable => Ok(votable::export_many(&pairs)?),
        Format::TscatJson => tscat_json::export(txn, &pairs).map_err(encoding),
        Format::Tfcat => match pairs.as_slice() {
            [(catalogue, events)] => Ok(tfcat::export(txn, catalogue, events, value_range)?),
            _ => Err(TransferError::Encoding(
                "a TFCat file holds one catalogue".to_owned(),
            )),
        },
        Format::Csv => {
            let members = exported.iter().flat_map(|(_, members)| members.iter());
            Ok(csv_table::export(txn, members)?)
        }
        Format::HpEvent => {
            let members = exported.iter().flat_map(|(_, members)| members.iter());
            let title = match exported.as_slice() {
                [(catalogue, _)] => catalogue.name.clone(),
                _ => "Catalogues".to_owned(),
            };
            Ok(hpevent::export(txn, members, &title))
        }
    }
}

fn events_of(members: &[Member]) -> Vec<EventRecord> {
    members
        .iter()
        .filter_map(|member| match member {
            Member::Event { record, .. } => Some(record.clone()),
            Member::Derived { .. } => None,
        })
        .collect()
}

fn encoding(error: impl std::fmt::Display) -> TransferError {
    TransferError::Encoding(error.to_string())
}

/// The file name for catalogues: the one catalogue's name, or "catalogues", made safe for
/// every file system.
pub fn file_name(names: &[String], format: Format) -> String {
    let base = match names {
        [one] => sanitise(one),
        _ => String::new(),
    };
    let base = if base.is_empty() {
        "catalogues".to_owned()
    } else {
        base
    };
    format!("{base}.{}", format.extension())
}

/// Letters, digits, `-`, `_` and `.` stay; any other run of characters becomes one `_`.
fn sanitise(name: &str) -> String {
    let mut safe = String::with_capacity(name.len());
    for character in name.trim().chars() {
        if character.is_alphanumeric() || matches!(character, '-' | '_' | '.') {
            safe.push(character);
        } else if !safe.ends_with('_') {
            safe.push('_');
        }
    }
    safe.trim_matches(['_', '.']).chars().take(100).collect()
}

/// A file read, before anything is written.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Votable(Imported),
    Tscat(TscatImport),
    /// A TFCat file, with the name of the catalogue it makes.
    Tfcat(TfcatImport, String),
    Csv(CsvImport),
    HpEvent(HpEventImport),
}

/// Reads a file by what it holds, whatever its name says: XML is a VOTable, JSON is TFCat or
/// tscat, `#` header lines naming `FieldNames` an HPEvent list, anything else a CSV table. A TFCat file without a title, or a CSV file, names its
/// catalogue after `file_name`.
pub fn read(text: &str, file_name: &str) -> Result<Incoming, TransferError> {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    match text.chars().next() {
        Some('<') => Ok(Incoming::Votable(votable::import(text)?)),
        Some('{') if is_feature_collection(text) => {
            let import = tfcat::parse(text)?;
            let name = import.name(None, file_name);
            Ok(Incoming::Tfcat(import, name))
        }
        Some('{') => Ok(Incoming::Tscat(tscat_json::parse(text)?)),
        Some('#') if is_hpevent(text) => Ok(Incoming::HpEvent(hpevent::parse(text, file_name)?)),
        _ => Ok(Incoming::Csv(csv_table::parse(text, file_name)?)),
    }
}

/// An HPEvent list names its fields in a `#FieldNames:` header line.
fn is_hpevent(text: &str) -> bool {
    text.lines()
        .take_while(|line| line.starts_with('#'))
        .any(|line| {
            line.trim_start_matches('#')
                .trim_start()
                .starts_with("FieldNames")
        })
}

/// TFCat is GeoJSON: a `FeatureCollection`. tscat's JSON has no `type`.
fn is_feature_collection(text: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Typed {
        #[serde(rename = "type")]
        kind: Option<String>,
    }
    serde_json::from_str::<Typed>(text)
        .is_ok_and(|typed| typed.kind.as_deref() == Some("FeatureCollection"))
}

/// What an import will do to the project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub new_catalogues: usize,
    pub updated_catalogues: usize,
    pub new_events: usize,
    pub updated_events: usize,
}

pub fn summary<T: ReadTxn>(txn: &T, incoming: &Incoming) -> Summary {
    let (catalogues, events): (Vec<Option<&str>>, Vec<&EventRecord>) = match incoming {
        Incoming::Votable(imported) => (
            imported.tables.iter().map(|_| None).collect(),
            imported
                .tables
                .iter()
                .flat_map(|table| &table.events)
                .collect(),
        ),
        Incoming::Tscat(import) => (
            import
                .catalogues
                .iter()
                .map(|catalogue| Some(catalogue.uuid.as_str()))
                .collect(),
            import.events.iter().collect(),
        ),
        Incoming::Tfcat(import, _) => (vec![None], import.events.iter().collect()),
        Incoming::Csv(import) => (vec![None], import.events.iter().collect()),
        Incoming::HpEvent(import) => (vec![None], import.events.iter().collect()),
    };
    let uuids: BTreeSet<&str> = events.iter().map(|event| event.uuid.as_str()).collect();
    let updated_events = uuids
        .iter()
        .filter(|uuid| model::event(txn, uuid).is_some())
        .count();
    let updated_catalogues = catalogues
        .iter()
        .flatten()
        .filter(|uuid| model::catalogue(txn, uuid).is_some())
        .count();
    Summary {
        new_catalogues: catalogues.len() - updated_catalogues,
        updated_catalogues,
        new_events: uuids.len() - updated_events,
        updated_events,
    }
}

impl Summary {
    /// "Adds 2 catalogues and 300 events, updates 5 events (same ids)."
    pub fn text(&self) -> String {
        let adds = both(self.new_catalogues, self.new_events);
        let updates = both(self.updated_catalogues, self.updated_events);
        match (adds, updates) {
            (None, None) => "The file holds no catalogue and no event.".to_owned(),
            (Some(adds), None) => format!("Adds {adds}."),
            (None, Some(updates)) => format!("Updates {updates} (same ids)."),
            (Some(adds), Some(updates)) => format!("Adds {adds}, updates {updates} (same ids)."),
        }
    }
}

fn both(catalogues: usize, events: usize) -> Option<String> {
    let parts: Vec<String> = [(catalogues, "catalogue"), (events, "event")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, noun)| count_of(count, noun))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" and "))
}

fn count_of(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

/// What the file says could not come across as it was.
pub fn warnings(incoming: &Incoming) -> &[String] {
    match incoming {
        Incoming::Votable(_) => &[],
        Incoming::Tscat(import) => &import.warnings,
        Incoming::Tfcat(import, _) => &import.warnings,
        Incoming::Csv(import) => &import.warnings,
        Incoming::HpEvent(_) => &[],
    }
}

/// The name the catalogue will get, when the file makes exactly one: the import dialog
/// offers it to change. A tscat file, or a VOTable of several tables, names its own.
pub fn proposed_name(incoming: &Incoming) -> Option<String> {
    match incoming {
        Incoming::Votable(imported) => match imported.tables.as_slice() {
            [table] => Some(imported.name.clone().unwrap_or_else(|| table.name.clone())),
            _ => None,
        },
        Incoming::Tscat(_) => None,
        Incoming::Tfcat(_, name) => Some(name.clone()),
        Incoming::Csv(import) => Some(import.name.clone()),
        Incoming::HpEvent(import) => Some(import.name.clone()),
    }
}

/// The file, its one catalogue named `name`; as it was when it makes several.
pub fn renamed(incoming: Incoming, name: &str) -> Incoming {
    let name = name.trim();
    if name.is_empty() || proposed_name(&incoming).is_none() {
        return incoming;
    }
    match incoming {
        Incoming::Votable(mut imported) => {
            imported.name = Some(name.to_owned());
            Incoming::Votable(imported)
        }
        Incoming::Tfcat(import, _) => Incoming::Tfcat(import, name.to_owned()),
        Incoming::Csv(mut import) => {
            import.name = name.to_owned();
            Incoming::Csv(import)
        }
        Incoming::HpEvent(mut import) => {
            import.name = name.to_owned();
            Incoming::HpEvent(import)
        }
        other @ Incoming::Tscat(_) => other,
    }
}

/// Writes the file in the caller's transaction, so the import is one change.
pub fn write(
    txn: &mut TransactionMut<'_>,
    incoming: &Incoming,
    now: Timestamp,
) -> Result<Written, WriteError> {
    match incoming {
        Incoming::Votable(imported) => votable::write(txn, imported, None),
        Incoming::Tscat(import) => tscat_json::write(txn, import, now),
        Incoming::Tfcat(import, name) => tfcat::write(txn, import, name, now),
        Incoming::Csv(import) => csv_table::write(txn, import, None),
        Incoming::HpEvent(import) => hpevent::write(txn, import, None),
    }
}

#[cfg(test)]
mod tests;
