use super::{Point, chart, split};
use agentdrome_metrics::Metric;
use serde_json::{Value, json};

fn point(at: i64, percent: f64, reset: i64) -> Point {
    let m: Metric = serde_json::from_value(json!({"key":"cycle","label":"Cycle",
        "percent":percent,"reset_at":reset}))
    .unwrap();
    Point::new(at, m)
}

fn current(points: &[Point], to: i64) -> Value {
    split(points, to, false, None).current.unwrap().value(false)
}

#[test]
fn stale_reset_on_boundary_starts_new_cycle_with_no_cross_cycle_forecast() {
    let points = [
        point(5, 95., 100),
        point(100, 2., 100),
        point(105, 25., 400),
    ];
    let windows = split(&points, 106, false, None);
    let last = windows.previous.unwrap().value(false);
    let this = windows.current.unwrap().value(false);
    assert_eq!(last["samples"], 1);
    assert_eq!(last["to"], 100);
    assert_eq!(this["from"], 100);
    assert_eq!(this["samples"], 2);
    assert_eq!(this["reset_at"], 400);
    assert!(this["exhausted_at"].is_null());
}

#[test]
fn idle_gaps_no_change_corrections_and_single_observations_suppress_prediction() {
    let cases = [
        (vec![point(1, 5., 5000)], 2),
        (vec![point(1, 5., 5000), point(10, 5., 5000)], 11),
        (vec![point(1, 5., 5000), point(10, 5.5, 5000)], 11),
        (vec![point(1, 65., 5000), point(10, 55., 5000)], 11),
        (vec![point(1, 5., 5000), point(3602, 55., 5000)], 3603),
        (
            vec![
                point(1, 5., 5000),
                point(20, 30., 5000),
                point(700, 30., 5000),
            ],
            701,
        ),
        (vec![point(1, 5., 5000), point(10, 55., 5000)], 612),
        (vec![point(1, 5., 5000), point(1, 45., 5000)], 2),
        (vec![point(1, 5., 100), point(50, 6., 100)], 51),
    ];
    for (points, to) in cases {
        let window = current(&points, to);
        assert!(window["exhausted_at"].is_null(), "{window}");
        assert!(window["reason"].is_string());
    }
}

#[test]
fn plateau_time_is_counted_and_an_absolute_balance_can_predict_without_percent() {
    let pts = [
        point(10, 20., 900),
        point(15, 20., 900),
        point(20, 60., 900),
    ];
    let cycle = current(&pts, 21);
    assert_eq!(cycle["exhausted_at"], 30);
    let balance = |at, remaining| {
        Point::new(
            at,
            serde_json::from_value(json!({
        "key":"balance","label":"USD","remaining":remaining,"unit":"USD"}))
            .unwrap(),
        )
    };
    let actual = current(&[balance(20, 10), balance(30, 5)], 31);
    assert_eq!(actual["exhausted_at"], 40);
    assert!(actual["percent_per_hour"].is_null());
    assert_eq!(actual["remaining_per_hour"], 1800.);
    let spent = current(&[balance(20, 0)], 21);
    assert_eq!(spent["observed_exhaustion"], true);
    assert_eq!(spent["exhausted_at"], 20);
}

#[test]
fn downsampling_preserves_peaks_and_computation_keeps_all_samples() {
    let pts: Vec<_> = (1..=5500)
        .map(|at| point(at, if at == 5446 { 100. } else { 3. }, 6000))
        .collect();
    let shown = chart(&pts, 500);
    assert!(shown.len() <= 500);
    assert_eq!(shown[0].at, 1);
    assert_eq!(shown.last().unwrap().at, 5500);
    assert!(shown.iter().any(|p| p.percent == Some(100.)));
    let window = current(&pts, 5501);
    assert_eq!(window["samples"], 5500);
    assert_eq!(window["peak_percent"], 100.);
    assert_eq!(window["last_percent"], 3.);
}
