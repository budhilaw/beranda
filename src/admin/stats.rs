use super::{Chrome, chrome};
use crate::{AppState, auth::Owner, error::AppError, stats, util, view};
use askama::Template;
use axum::{
    Router,
    extract::{Query, State},
    response::Response,
    routing::get,
};
use serde::Deserialize;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/admin/stats", get(page))
}

const SPANS: [i64; 3] = [7, 30, 90];
/// The drawing's own units; the page scales it to the width it has.
const WIDTH: f64 = 720.0;
const HEIGHT: f64 = 180.0;

struct Bar {
    x: String,
    y: String,
    width: String,
    height: String,
    tip: String,
}

struct Chart {
    bars: Vec<Bar>,
    /// The value the top line stands for, and the one halfway up.
    top: i64,
    middle: i64,
    first: String,
    last: String,
}

#[derive(Template)]
#[template(path = "admin/stats.html")]
struct StatsPage {
    c: Chrome,
    on: bool,
    span: i64,
    spans: [i64; 3],
    r: stats::Report,
    chart: Chart,
}

/// The next round number at or above `n`: 1, 2 or 5 times a power of ten, and never under 4.
fn round_up(n: i64) -> i64 {
    let mut step = 1;
    loop {
        for m in [1, 2, 5] {
            if m * step >= n.max(4) {
                return m * step;
            }
        }
        step *= 10;
    }
}

fn chart(r: &stats::Report) -> Chart {
    let top = round_up(r.busiest);
    let slot = WIDTH / r.days.len().max(1) as f64;
    // A 2-unit gap between bars, and never a bar wider than 28.
    let width = (slot - 2.0).clamp(1.0, 28.0);
    let bars = r
        .days
        .iter()
        .enumerate()
        .map(|(i, day)| {
            let height = if day.views == 0 { 0.0 } else { (day.views as f64 / top as f64 * HEIGHT).max(2.0) };
            Bar {
                x: format!("{:.1}", i as f64 * slot + (slot - width) / 2.0),
                y: format!("{:.1}", HEIGHT - height),
                width: format!("{width:.1}"),
                height: format!("{height:.1}"),
                tip: format!("{}: {} view{}, {} visitor{}", day.date, day.views, plural(day.views), day.people, plural(day.people)),
            }
        })
        .collect();
    Chart {
        bars,
        top,
        middle: top / 2,
        first: r.days.first().map(|d| d.short.clone()).unwrap_or_default(),
        last: r.days.last().map(|d| d.short.clone()).unwrap_or_default(),
    }
}

fn plural(n: i64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[derive(Deserialize)]
struct SpanQuery {
    days: Option<i64>,
}

async fn page(Owner(who): Owner, State(app): State<AppState>, Query(q): Query<SpanQuery>) -> Result<Response, AppError> {
    let span = q.days.filter(|d| SPANS.contains(d)).unwrap_or(30);
    let site = app.site();
    // What was counted in the last minute is still in memory; write it first so the page is current.
    stats::flush(&app).await?;
    let today = stats::day_of(util::now(), site.utc_offset);
    let r = app.db.run(move |c| stats::report(c, span, today)).await?;
    let chart = chart(&r);
    view::page(StatsPage { c: chrome(&app, &who, "stats", None).await?, on: site.stats_on, span, spans: SPANS, r, chart })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_of_the_chart_is_a_round_number() {
        assert_eq!([0, 3, 4, 5, 11, 49, 51, 999].map(round_up), [5, 5, 5, 5, 20, 50, 100, 1000]);
    }
}
