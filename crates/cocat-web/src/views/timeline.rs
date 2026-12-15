//! The strip of where the events on screen lie in time, and the period picked on it.

use leptos::html::Div;
use leptos::prelude::*;
use web_sys::PointerEvent;

use crate::catalogues::Beside;
use crate::layout::{Bar, bars_against, histogram, lane, slice_label, ticks};
use crate::period::{Extent, Grip, Period, Tap, counts_text, strip_label};
use crate::rows::Row;
use crate::views::catalogue::Members;

/// Slices of the strip: about two pixels each at desktop width.
const BUCKETS: usize = 400;
const TICKS: usize = 4;
/// How far from a handle, in pixels, a press still grabs it.
const MOUSE_REACH: f64 = 8.0;
const TOUCH_REACH: f64 = 18.0;

#[derive(Clone, PartialEq, Default)]
struct Strip {
    /// Every event of the catalogue, in grey behind the matches; none without a filter.
    context: Vec<Bar>,
    bars: Vec<Bar>,
    ticks: Vec<String>,
    extent: Option<Extent>,
    label: String,
    /// The counts per slice, for the label under the pointer.
    whole: Vec<u32>,
    matched: Vec<u32>,
}

#[component]
pub fn Timeline(
    members: Members,
    matching: Memo<Vec<usize>>,
    period: RwSignal<Option<Period>>,
    selected: RwSignal<Option<Row>>,
    /// The catalogue a comparison compares with, drawn under the strip.
    #[prop(optional)]
    beside: Option<Memo<Option<Beside>>>,
) -> impl IntoView {
    let strip = Memo::new(move |_| {
        members.with(|members| {
            let Ok(rows) = members else {
                return Strip::default();
            };
            let ranges: Vec<(i64, i64)> = matching.with(|matching| {
                matching
                    .iter()
                    .map(|&index| (rows[index].start, rows[index].stop))
                    .collect()
            });
            let all: Vec<(i64, i64)> = rows.iter().map(|row| (row.start, row.stop)).collect();
            let extent = Extent::of(&all);
            let counts = |ranges: &[(i64, i64)]| {
                extent.map_or_else(Vec::new, |extent| histogram(ranges, &extent, BUCKETS))
            };
            let whole = counts(&all);
            let matched = counts(&ranges);
            let fullest = whole.iter().copied().max().unwrap_or(0);
            let filtered = ranges.len() < all.len();
            Strip {
                context: if filtered {
                    bars_against(&whole, fullest)
                } else {
                    Vec::new()
                },
                bars: bars_against(&matched, fullest),
                ticks: extent
                    .map(|extent| ticks(extent.first, extent.last, TICKS))
                    .unwrap_or_default(),
                extent,
                label: strip_label(ranges.len(), extent),
                whole,
                matched,
            }
        })
    });
    let extent = Memo::new(move |_| strip.with(|strip| strip.extent));
    let hover = RwSignal::new(None::<f64>);
    let tip = move || {
        let at = hover.get()?;
        strip.with(|strip| {
            let extent = strip.extent?;
            let slice = ((at * strip.whole.len() as f64) as usize).min(strip.whole.len().checked_sub(1)?);
            let text = slice_label(slice, &strip.matched, &strip.whole, &extent);
            let (style, flip) = (format!("left: {:.3}%", at * 100.0), at > 0.5);
            Some(view! { <span class="strip-tip" class:flip=flip style=style aria-hidden="true">{text}</span> })
        })
    };
    view! {
        <section class="timeline" tabindex="-1"
            aria-label=move || strip.with(|strip| strip.label.clone())
            on:keydown=move |event| if event.key() == "Escape" { period.set(None); }>
            <Brush extent period hover>
                {move || strip.with(|strip| strip.context.iter().map(|context| bar(context, "bar context")).collect_view())}
                {move || strip.with(|strip| strip.bars.iter().map(|matched| bar(matched, "bar")).collect_view())}
                {move || marker(extent.get()?, selected.get()?)}
                {tip}
            </Brush>
            {move || {
                let other = beside?.get()?;
                let bars = lane(&other.ranges, &extent.get()?, BUCKETS);
                Some(view! {
                    <div class="lane" aria-hidden="true">
                        {bars.iter().map(|other| bar(other, "bar other")).collect_view()}
                    </div>
                })
            }}
            <div class="axis">
                {move || strip.with(|strip| {
                    strip.ticks.iter().map(|tick| view! { <span>{tick.clone()}</span> }).collect_view()
                })}
            </div>
            {move || {
                let other = beside?.get()?;
                let empty = extent.get().is_none_or(|extent| lane(&other.ranges, &extent, BUCKETS).is_empty());
                Some(view! {
                    <p class="lane-legend"><span class="swatch" aria-hidden="true"></span>
                        {format!("Below: the events of {}", lane_name(&other.name, empty))}</p>
                })
            }}
        </section>
    }
}

/// The strip as a surface to drag a period on: press and drag to pick one, drag a handle
/// or the band to change it, double-tap to clear it.
#[component]
fn Brush(
    extent: Memo<Option<Extent>>,
    period: RwSignal<Option<Period>>,
    /// Where the pointer is over the strip, as a fraction of its width.
    hover: RwSignal<Option<f64>>,
    children: Children,
) -> impl IntoView {
    let node = NodeRef::<Div>::new();
    let grip = StoredValue::new(None::<Grip>);
    let last_tap = StoredValue::new(None::<Tap>);
    let pointer = move |event: &PointerEvent| {
        let rect = node.get_untracked()?.get_bounding_client_rect();
        let extent = extent.get_untracked()?;
        Some((
            extent,
            f64::from(event.client_x()) - rect.left(),
            rect.width(),
        ))
    };
    let press = move |event: PointerEvent| {
        let Some((extent, x, width)) = pointer(&event) else {
            return;
        };
        let tap = Tap {
            at: event.time_stamp(),
            x,
        };
        if tap.doubles(last_tap.get_value()) {
            last_tap.set_value(None);
            grip.set_value(None);
            period.set(None);
            return;
        }
        last_tap.set_value(Some(tap));
        let reach = if event.pointer_type() == "touch" {
            TOUCH_REACH
        } else {
            MOUSE_REACH
        };
        grip.set_value(Some(Grip::at(
            period.get_untracked(),
            &extent,
            x,
            width,
            reach,
        )));
        if let Some(node) = node.get_untracked() {
            // Without the capture, the drag still follows the pointer while it is over the strip.
            let _ = node.set_pointer_capture(event.pointer_id());
        }
    };
    let drag = move |event: PointerEvent| {
        hover.set(pointer(&event).map(|(_, x, width)| (x / width).clamp(0.0, 1.0)));
        let (Some(held), Some((extent, x, width))) = (grip.get_value(), pointer(&event)) else {
            return;
        };
        let picked = held.drag(extent.time_at(x, width), &extent);
        if !picked.is_empty() {
            period.set(Some(picked));
        }
    };
    let release = move |_: PointerEvent| grip.set_value(None);
    let band = move || {
        let (extent, period) = (extent.get()?, period.get()?);
        let left = extent.percent_of(period.start);
        let width = extent.percent_of(period.stop) - left;
        let style = format!("left: {left:.3}%; width: {width:.3}%");
        Some(view! {
            <div class="band" role="group" tabindex="0" style=style
                aria-label=format!("Selected period {}. Press Escape to clear it.", period.text())>
                <span class="handle start" aria-hidden="true"></span>
                <span class="handle stop" aria-hidden="true"></span>
            </div>
        })
    };
    view! {
        <div class="strip" node_ref=node
            on:pointerdown=press on:pointermove=drag on:pointerup=release on:pointercancel=release
            on:pointerleave=move |_| hover.set(None)>
            {children()}
            {band}
        </div>
    }
}

/// The period's dates and how many events it keeps, above the table, of all the events of
/// the catalogue, as the statistics count them.
#[component]
pub fn PeriodLine(
    period: RwSignal<Option<Period>>,
    order: Memo<Vec<usize>>,
    members: Members,
) -> impl IntoView {
    let all = move || members.with(|members| members.map_or(0, <[Row]>::len));
    let text = move || {
        period
            .get()
            .map(|period| counts_text(&period, order.with(Vec::len), all()))
    };
    view! {
        <Show when=move || period.with(Option::is_some)>
            <p class="period-line" role="status">
                <span>{text}</span>
                <button type="button" class="link-button" on:click=move |_| period.set(None)>"✕ Clear"</button>
            </p>
        </Show>
    }
}

fn lane_name(name: &str, empty: bool) -> String {
    if empty {
        format!("{name} · no events in this period")
    } else {
        name.to_owned()
    }
}

fn bar(bar: &Bar, class: &'static str) -> impl IntoView + use<> {
    let style = format!(
        "left: {:.3}%; width: {:.3}%; height: {:.1}%",
        bar.left, bar.width, bar.height
    );
    view! { <span class=class style=style></span> }
}

/// Where the event open in the detail panel lies.
fn marker(extent: Extent, row: Row) -> Option<impl IntoView + use<>> {
    let left = extent.percent_of(row.start);
    let width = extent.percent_of(row.stop) - left;
    let style = format!("left: {left:.3}%; width: {width:.3}%");
    Some(view! { <span class="marker" style=style aria-hidden="true"></span> })
}
