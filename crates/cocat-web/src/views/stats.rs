//! What the events on screen add up to, in the panel while no event is open.

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::HtmlDetailsElement;

use crate::filter_terms;
use crate::format::{duration_text, grouped};
use crate::period::Period;
use crate::search::Side;
use crate::stats::{
    self, CatalogueStats, Counted, LOG_TICKS, Spread, Values, WholeStats, log_position,
    number_text, percent_text,
};
use crate::views::catalogue::OnScreen;
use crate::views::controls::Hint;
use crate::views::search::Boxed;

/// Where the open sections are remembered, for this visitor only.
const OPEN_KEY: &str = "cocat.stats.open";

/// What the panel counts: the rows the table shows, or, for a catalogue read in pages, all
/// its events as the server counted them.
#[derive(Clone, Copy)]
pub enum Figures {
    Rows(OnScreen),
    /// `None` while the server counts; the error when it could not.
    Whole(RwSignal<Option<Result<WholeStats, String>>>),
}

#[component]
pub fn Statistics(screen: RwSignal<Option<Figures>>) -> impl IntoView {
    move || {
        screen.get().map(|figures| match figures {
            Figures::Rows(on_screen) => view! { <Summary on_screen/> }.into_any(),
            Figures::Whole(counted) => view! { <WholeSummary counted/> }.into_any(),
        })
    }
}

#[component]
fn Summary(on_screen: OnScreen) -> impl IntoView {
    // No heading of its own: the line under the page's title already counts what is shown.
    let counted = Memo::new(move |_| on_screen.with(|rows, _| stats::summary(rows)));
    let body = move || {
        counted.with(|stats| match stats.count {
            0 => view! { <p class="quiet">"Statistics show once the table lists events."</p> }
                .into_any(),
            _ => summary_view(stats).into_any(),
        })
    };
    view! {
        <PanelHead/>
        {body}
        <Show when=move || counted.with(|stats| stats.count > 0)>
            <More source=Source::Rows(on_screen)/>
            <StatsHint/>
        </Show>
    }
}

/// The server's count of a catalogue the page reads in pages: the table shows only some of
/// its events, the statistics are of all of them.
#[component]
fn WholeSummary(counted: RwSignal<Option<Result<WholeStats, String>>>) -> impl IntoView {
    let body = move || match counted.get() {
        None => view! { <p class="quiet">"Counting every event of the catalogue…"</p> }.into_any(),
        Some(Err(error)) => {
            view! { <p class="quiet">{format!("The statistics could not be counted: {error}")}</p> }
                .into_any()
        }
        Some(Ok(whole)) if whole.summary.count == 0 => {
            view! { <p class="quiet">"The catalogue holds no events."</p> }.into_any()
        }
        Some(Ok(whole)) => {
            let note = format!(
                "Of all {} events of the catalogue",
                grouped(whole.summary.count)
            );
            let summary = summary_view(&whole.summary);
            view! {
                <p class="stat-note">{note}</p>
                {summary}
                <More source=Source::Whole(StoredValue::new(whole))/>
                <StatsHint/>
            }
            .into_any()
        }
    };
    view! {
        <PanelHead/>
        {body}
    }
}

#[component]
fn PanelHead() -> impl IntoView {
    view! {
        <div class="panel-head">
            <span class="eyebrow">"Statistics"</span>
        </div>
    }
}

#[component]
fn StatsHint() -> impl IntoView {
    view! {
        <Hint anchor="statistics" topic="statistics"
            text="Coverage counts overlapping time once; gaps are the waits between events."/>
    }
}

fn summary_view(stats: &CatalogueStats) -> impl IntoView + use<> {
    let span = stats
        .span
        .map(|(first, last)| Period::between(first, last).text());
    let pairs = stats.overlapping_pairs as usize;
    let percent = stats
        .coverage_percent()
        .map(|percent| format!("{} of the span", percent_text(percent)));
    // Overlaps are often duplicates or a list merged twice: a line of its own, not a footnote.
    let overlaps = (pairs > 0).then(|| {
        let what = if pairs == 1 {
            "pair of events overlaps"
        } else {
            "pairs of events overlap"
        };
        format!("{} {what}", grouped(pairs))
    });
    let span = span.map(|text| {
        text.split(" → ")
            .map(|end| view! { <span class="nowrap">{end.to_owned()}</span> })
            .collect::<Vec<_>>()
    });
    let lengths = (!stats.instants()).then(|| {
        view! {
            <dl class="facts stat-facts">
                <dt>"Coverage"</dt>
                <dd>
                    {format!("{} covered", duration_text(stats.covered))}
                    {percent.map(|percent| view! { <span class="stat-note">{percent}</span> })}
                    {overlaps.map(|overlaps| view! { <span class="stat-warning">{overlaps}</span> })}
                </dd>
                <dt>"Duration"</dt><dd>{stats.duration.map(spread_view)}</dd>
            </dl>
            <Histogram bins=stats.durations.clone() ticks=log_ticks() label="Durations"/>
        }
    });
    let rate = stats.instants().then(|| {
        view! {
            <dl class="facts stat-facts">
                <dt>"Rate"</dt>
                <dd>
                    {stats.rate_text()}
                    <span class="stat-note">"instant events: no durations"</span>
                </dd>
            </dl>
        }
    });
    view! {
        <dl class="facts stat-facts">
            <dt>"Span"</dt>
            <dd>{span.map(|mut ends| {
                let last = ends.pop();
                view! { {ends}" → "{last} }
            })}</dd>
        </dl>
        {rate}
        {lengths}
        <section>
            <h3 class="section-label">"Event tags"</h3>
            <Shares counted=stats.tags.clone() total=stats.count missing="untagged"/>
        </section>
    }
}

fn spread_view(spread: Spread) -> impl IntoView {
    let range = format!(
        "from {} to {}",
        duration_text(spread.min),
        duration_text(spread.max)
    );
    view! {
        {format!("median {}", duration_text(spread.median))}
        <span class="stat-note">{range}</span>
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn log_ticks() -> Vec<(String, f64)> {
    LOG_TICKS
        .iter()
        .map(|&(label, nanos)| (label.to_owned(), log_position(nanos)))
        .collect()
}

/// One bar per value, its length the share of the events that have it.
#[component]
fn Shares(counted: Counted, total: usize, missing: &'static str) -> impl IntoView {
    let percent = move |count: usize| count as f64 / total.max(1) as f64 * 100.0;
    let rows = counted
        .shares
        .into_iter()
        .map(|share| {
            let share_percent = percent(share.count);
            view! {
                <span class="stat-name" title=share.name.clone()>{share.name.clone()}</span>
                <span class="stat-track"><span style=format!("width: {share_percent:.1}%")></span></span>
                <span class="stat-num">{format!("{} · {}", share.count, percent_text(share_percent))}</span>
            }
        })
        .collect_view();
    view! {
        <div class="stat-bars">{rows}</div>
        {(counted.missing > 0).then(|| view! {
            <p class="stat-note">{format!("{} {missing}", counted.missing)}</p>
        })}
    }
}

/// Bars over fixed bins, scaled to the fullest, with labels placed along the axis.
#[component]
fn Histogram(bins: Vec<u32>, ticks: Vec<(String, f64)>, label: &'static str) -> impl IntoView {
    let fullest = bins.iter().copied().max().unwrap_or(0).max(1);
    let bars = bins
        .into_iter()
        .map(|count| {
            let height = f64::from(count) / f64::from(fullest) * 100.0;
            let title = format!(
                "{} event{}",
                grouped(count as usize),
                plural(count as usize)
            );
            view! { <span title=title style=format!("height: {height:.1}%")></span> }
        })
        .collect_view();
    let ticks = ticks
        .into_iter()
        .map(|(text, at)| {
            let edge = match at {
                0.0 => "start",
                100.0 => "end",
                _ => "",
            };
            view! { <span class=edge style=format!("left: {at:.1}%")>{text}</span> }
        })
        .collect_view();
    view! {
        <div class="histogram" role="img" aria-label=label>
            <div class="histogram-bars">{bars}</div>
            <div class="histogram-axis">{ticks}</div>
        </div>
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Gaps,
    Status,
    Attributes,
    Tags,
    Authors,
}

impl Section {
    const ALL: [Section; 5] = [
        Section::Gaps,
        Section::Status,
        Section::Attributes,
        Section::Tags,
        Section::Authors,
    ];

    fn id(self) -> &'static str {
        match self {
            Section::Gaps => "gaps",
            Section::Status => "status",
            Section::Attributes => "attributes",
            Section::Tags => "tags",
            Section::Authors => "authors",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Section::Gaps => "Gaps between events",
            Section::Status => "Status and confidence",
            Section::Attributes => "Event attributes",
            Section::Tags => "All event tags",
            Section::Authors => "Authors",
        }
    }

    fn body(self, source: Source) -> AnyView {
        match source {
            Source::Rows(on_screen) => on_screen
                .with(|rows, _| part_view(self.of_rows(rows), rows.len(), Some(on_screen.boxed))),
            Source::Whole(whole) => {
                whole.with_value(|whole| part_view(self.of_whole(whole), whole.summary.count, None))
            }
        }
    }

    fn of_rows(self, rows: &[&crate::rows::Row]) -> Part {
        match self {
            Section::Gaps => Part::Gaps(stats::gaps(rows)),
            Section::Status => Part::Status(stats::statuses(rows)),
            Section::Attributes => Part::Attributes(stats::attributes(rows)),
            Section::Tags => Part::Tags(stats::all_tags(rows)),
            Section::Authors => Part::Authors(stats::authors(rows)),
        }
    }

    fn of_whole(self, whole: &WholeStats) -> Part {
        match self {
            Section::Gaps => Part::Gaps(whole.gaps.clone()),
            Section::Status => Part::Status(whole.statuses.clone()),
            Section::Attributes => Part::Attributes(whole.attributes.clone()),
            Section::Tags => Part::Tags(whole.tags.clone()),
            Section::Authors => Part::Authors(whole.authors.clone()),
        }
    }
}

/// Where the extra sections read: the rows on screen, counted as a section opens, or the
/// server's count of the whole catalogue.
#[derive(Clone, Copy)]
enum Source {
    Rows(OnScreen),
    Whole(StoredValue<WholeStats>),
}

/// One section's figures, whichever source counted them.
enum Part {
    Gaps(stats::Gaps),
    Status(stats::Statuses),
    Attributes(Vec<stats::AttributeStats>),
    Tags(stats::TagStats),
    Authors(Counted),
}

/// `boxed` is the search box a click on a value filters by; none where the events cannot be
/// filtered yet.
fn part_view(part: Part, total: usize, boxed: Option<Boxed>) -> AnyView {
    match part {
        Part::Gaps(gaps) => gaps_view(gaps).into_any(),
        Part::Status(statuses) => statuses_view(statuses, total).into_any(),
        Part::Attributes(attributes) => attributes_view(attributes, boxed).into_any(),
        Part::Tags(tags) => tags_view(tags, total).into_any(),
        Part::Authors(authors) => {
            view! { <Shares counted=authors total missing="without an author"/> }.into_any()
        }
    }
}

/// The extra sections, closed until asked for. A closed section computes nothing.
#[component]
fn More(source: Source) -> impl IntoView {
    let open = RwSignal::new(remembered());
    Effect::new(move |_| open.with(|open| remember(open)));
    let sections = Section::ALL
        .into_iter()
        .map(|section| {
            let id = section.id();
            let is_open = move || open.with(|open| open.iter().any(|known| known == id));
            let toggled = move |event: leptos::ev::Event| {
                let Some(details) = event
                    .target()
                    .and_then(|target| target.dyn_into::<HtmlDetailsElement>().ok())
                else {
                    return;
                };
                let now = details.open();
                if now != is_open() {
                    open.update(|open| match now {
                        true => open.push(id.to_owned()),
                        false => open.retain(|known| known != id),
                    });
                }
            };
            view! {
                <details class="stat-more" data-section=id prop:open=is_open on:toggle=toggled>
                    <summary>{section.title()}</summary>
                    {move || is_open().then(|| section.body(source))}
                </details>
            }
        })
        .collect_view();
    view! {
        <section class="stat-sections">
            <h3 class="section-label">"More statistics"</h3>
            {sections}
        </section>
    }
}

fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

fn remembered() -> Vec<String> {
    storage()
        .and_then(|storage| storage.get_item(OPEN_KEY).ok().flatten())
        .map(|text| {
            text.split(',')
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The page works the same without storage; the choice is then forgotten on reload.
fn remember(open: &[String]) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(OPEN_KEY, &open.join(","));
    }
}

fn gaps_view(gaps: stats::Gaps) -> impl IntoView {
    match gaps.spread {
        None => {
            view! { <p class="stat-note">"No gaps: the events overlap or there is only one."</p> }
                .into_any()
        }
        Some(spread) => view! {
            <p class="stat-line">{spread_view(spread)}</p>
            <Histogram bins=gaps.bins ticks=log_ticks() label="Gaps between events"/>
        }
        .into_any(),
    }
}

fn statuses_view(statuses: stats::Statuses, total: usize) -> impl IntoView {
    let width = move |count: usize| count as f64 / total.max(1) as f64 * 100.0;
    let segments = statuses
        .counts
        .iter()
        .map(|&(status, count)| {
            view! {
                <span class=format!("stat-tone {}", status.name()) title=format!("{}: {count}", status.name())
                    style=format!("width: {:.2}%", width(count))></span>
            }
        })
        .collect_view();
    let legend = statuses
        .counts
        .iter()
        .map(|&(status, count)| {
            view! {
                <li><span class=format!("stat-swatch stat-tone {}", status.name())></span>
                    {status.name()} " " <span class="stat-num">{count}</span></li>
            }
        })
        .collect_view();
    let ends = vec![("0".to_owned(), 0.0), ("1".to_owned(), 100.0)];
    view! {
        <div class="stat-stack" role="img" aria-label="Events by status">{segments}</div>
        <ul class="stat-legend">{legend}</ul>
        {statuses.confidence_mean.map(|mean| view! {
            <p class="stat-line">{format!("Confidence: mean {}", number_text(mean))}</p>
            <Histogram bins=statuses.confidence_bins.clone() ticks=ends.clone() label="Confidence from 0 to 1"/>
        })}
        {(statuses.without_confidence > 0).then(|| view! {
            <p class="stat-note">{format!("{} without confidence", statuses.without_confidence)}</p>
        })}
    }
}

fn attributes_view(attributes: Vec<stats::AttributeStats>, boxed: Option<Boxed>) -> impl IntoView {
    if attributes.is_empty() {
        return view! { <p class="stat-note">"No event has attributes."</p> }.into_any();
    }
    let rows = attributes
        .into_iter()
        .map(|attribute| {
            let key = attribute.key.clone();
            let (summary, chart) = match attribute.values {
                Values::Numbers {
                    min,
                    median,
                    max,
                    bins,
                } => (
                    format!(
                        "{} to {}, median {}",
                        number_text(min),
                        number_text(max),
                        number_text(median)
                    ),
                    number_chart(&key, min, max, bins, boxed).into_any(),
                ),
                Values::Text { distinct, top } => (
                    format!("{distinct} value{}", plural(distinct)),
                    value_bars(&key, top, attribute.present, boxed).into_any(),
                ),
            };
            view! {
                <dt class="mono">{attribute.key}</dt>
                <dd>
                    <span class="stat-num">{format!("{} event{}", attribute.present, plural(attribute.present))}</span>
                    " · " {summary}
                    {chart}
                </dd>
            }
        })
        .collect_view();
    let note = match boxed {
        Some(_) => "Click a value or a bar to filter the events by it.",
        None => "Load all events to filter them by a value.",
    };
    view! {
        <dl class="attributes stat-attributes">{rows}</dl>
        <p class="stat-note">{note}</p>
    }
    .into_any()
}

/// Adds `term` to the filter: on the search side, the search would change instead, so the
/// statistics only filter there.
fn add_filter(boxed: Option<Boxed>, term: Option<String>) {
    if let (Some(boxed), Some(term)) = (boxed, term)
        && boxed.side.get_untracked() == Side::Filter
    {
        boxed
            .query
            .update(|query| *query = filter_terms::with_term(query, &term));
    }
}

/// The most frequent values of a text attribute, each a bar that filters by it.
fn value_bars(
    key: &str,
    top: Vec<stats::Share>,
    present: usize,
    boxed: Option<Boxed>,
) -> impl IntoView {
    let rows = top
        .into_iter()
        .map(|share| {
            let percent = share.count as f64 / present.max(1) as f64 * 100.0;
            let term = filter_terms::value_term(key, &share.name);
            let label = format!("Only events whose {key} is {}", share.name);
            view! {
                <button type="button" class="stat-name link-button" title=label.clone() aria-label=label
                    disabled=boxed.is_none() on:click=move |_| add_filter(boxed, term.clone())>{share.name.clone()}</button>
                <span class="stat-track"><span style=format!("width: {percent:.1}%")></span></span>
                <span class="stat-num">{share.count}</span>
            }
        })
        .collect_view();
    view! { <div class="stat-bars">{rows}</div> }
}

/// A numeric attribute's histogram, each bar a button that filters by its range.
fn number_chart(
    key: &str,
    min: f64,
    max: f64,
    bins: Vec<u32>,
    boxed: Option<Boxed>,
) -> impl IntoView {
    let fullest = bins.iter().copied().max().unwrap_or(0).max(1);
    let count = bins.len();
    let bars = bins
        .into_iter()
        .enumerate()
        .map(|(at, events)| {
            let (low, high) = stats::bin_range(min, max, count, at);
            let term = filter_terms::range_term(key, low, high, at + 1 == count);
            let height = f64::from(events) / f64::from(fullest) * 100.0;
            let label = format!(
                "{} to {}: {events} event{}",
                number_text(low),
                number_text(high),
                plural(events as usize)
            );
            view! {
                <button type="button" class="histogram-bar" title=label.clone() aria-label=label
                    disabled=events == 0 || boxed.is_none() on:click=move |_| add_filter(boxed, term.clone())>
                    <span style=format!("height: {height:.1}%")></span>
                </button>
            }
        })
        .collect_view();
    view! {
        <div class="histogram stat-chart">
            <div class="histogram-bars">{bars}</div>
            <div class="histogram-axis">
                <span class="start" style="left: 0%">{number_text(min)}</span>
                <span class="end" style="left: 100%">{number_text(max)}</span>
            </div>
        </div>
    }
}

fn tags_view(tags: stats::TagStats, total: usize) -> impl IntoView {
    let pairs = tags
        .pairs
        .iter()
        .map(|(first, second, count)| {
            view! { <li>{format!("{first} + {second}")} " " <span class="stat-num">{*count}</span></li> }
        })
        .collect_view();
    let has_pairs = !tags.pairs.is_empty();
    view! {
        <Shares counted=tags.tags total missing="untagged"/>
        {has_pairs.then(|| view! {
            <h4 class="section-label">"Often together"</h4>
            <ul class="plain stat-pairs">{pairs}</ul>
        })}
    }
}
