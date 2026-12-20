use super::{Action, Bounds, Error, parse_options, percentile, time};

const START: &str = "2030-01-02T09:00:00+08:00";
const END: &str = "2030-01-02T14:00:00+08:00";
const INTERVAL: &str = "2030-01-02T09:00:00+08:00/2030-01-02T14:00:00+08:00";

fn action(command: &str, flags: &[&str]) -> Result<Action, Error> {
    let args: Vec<_> = [command, "synthetic", "--out", "output"]
        .into_iter()
        .chain(flags.iter().copied())
        .map(str::to_owned)
        .collect();
    Ok(parse_options(&args)?.action)
}

#[test]
fn half_open_windows_and_nearest_rank_percentiles() -> Result<(), Error> {
    let bounds = time::interval(INTERVAL)?;
    assert!(!bounds.contains(bounds.start - 1.0));
    assert!(bounds.contains(bounds.start));
    assert!(bounds.contains(bounds.end - 1.0));
    assert!(!bounds.contains(bounds.end));
    let cutoff = time::timestamp("2030-01-02T09:00:00.900000+08:00")?;
    assert!(
        !Bounds {
            start: 0.0,
            end: cutoff
        }
        .contains(cutoff)
    );
    assert_eq!(percentile::<i64>(&[], 50), None);
    assert_eq!(percentile(&[1, 2, 3, 4], 50), Some(2));
    assert_eq!(percentile(&[1, 2, 3, 4], 99), Some(4));
    assert_eq!(percentile(&[1], 1), Some(1));
    assert_eq!(percentile(&[1, 2, 3], 0), Some(1));
    Ok(())
}

#[test]
fn windows_offsets_microseconds_and_extract_independence() -> Result<(), Error> {
    let morning = format!("morning={INTERVAL}");
    let afternoon = "afternoon=2030-01-02T14:00+08:00/2030-01-02T15:00+08:00";
    let flags = [
        "--window",
        &morning,
        "--window",
        afternoon,
        "--analysis-end",
        "2030-01-02T06:00:00.000001Z",
    ];
    let bounds = time::interval(INTERVAL)?;
    let options = action("summarize", &flags)?;
    assert!(
        matches!(options, Action::Summarize { windows, analysis_end }
        if windows == [("morning".to_owned(), bounds), ("afternoon".to_owned(), Bounds { start: bounds.end, end: bounds.end + time::HOUR })]
        && analysis_end == Some(bounds.end + 1.0))
    );
    let series = [
        "series",
        "synthetic",
        "--window",
        &morning,
        "--out",
        "charts",
        "--window",
        afternoon,
        "--analysis-end",
        "2030-01-02T06:00:00.000001Z",
        "--series-range",
        INTERVAL,
    ]
    .map(str::to_owned);
    assert!(matches!(parse_options(&series)?.action, Action::Series { range } if range == bounds));
    assert!(matches!(
        action("summarize", &[])?,
        Action::Summarize {
            analysis_end: None,
            ..
        }
    ));
    assert!(matches!(action("extract", &[])?, Action::Extract));
    for (flag, value) in [
        ("--window", morning.as_str()),
        ("--analysis-end", START),
        ("--series-range", INTERVAL),
    ] {
        assert!(action("extract", &[flag, value]).is_err());
    }
    Ok(())
}

#[test]
fn reversed_empty_or_malformed_intervals_and_timestamps() {
    for interval in [
        format!("{END}/{START}"),
        format!("{START}/{START}"),
        START.to_owned(),
        format!("{INTERVAL}/{END}"),
    ] {
        assert!(action("summarize", &["--window", &format!("bad={interval}")]).is_err());
        assert!(action("series", &["--series-range", &interval]).is_err());
    }
    for value in [
        "garbage",
        "2030-01-02",
        "2030-01-02T09:00:00",
        "2030-02-30T09:00:00Z",
        "2030-13-02T09:00:00Z",
        "2030-01-02T24:00:00Z",
        "2030-01-02T09:60:00Z",
        "2030-01-02T09:00:60Z",
        "2030-01-02T09:00:00+24:00",
        "2030-01-02T09:00:00+08:60",
        "2030-01-02T09:00:00.1234567Z",
        "2030-01-02T09:00.1Z",
        "9999-01-01T00:00Z",
    ] {
        assert!(
            action("summarize", &["--analysis-end", value]).is_err(),
            "{value}"
        );
        assert!(action("summarize", &["--window", &format!("bad={value}/{END}")]).is_err());
        assert!(
            action(
                "series",
                &["--series-range", INTERVAL, "--analysis-end", value]
            )
            .is_err()
        );
    }
}

#[test]
fn duplicate_reserved_and_missing_options() {
    for name in ["all", "p01", "p10", "p100", "1bad", "a.b", "_bad"] {
        assert!(action("summarize", &["--window", &format!("{name}={INTERVAL}")]).is_err());
    }
    let window = format!("a={INTERVAL}");
    assert!(action("summarize", &["--window", &window, "--window", &window]).is_err());
    for flags in [
        &["--analysis-end"][..],
        &["--unknown", START],
        &["--out", "again"],
        &["--window", INTERVAL],
        &["--window", &format!("= {INTERVAL}")],
        &["--analysis-end", START, "--analysis-end", END],
        &["--series-range", INTERVAL],
        &["--window", "--analysis-end"],
        &["--window", ""],
    ] {
        assert!(action("summarize", flags).is_err(), "{flags:?}");
    }
    assert!(parse_options(&["summarize".to_owned(), "synthetic".to_owned()]).is_err());
    assert!(action("series", &[]).is_err());
    assert!(
        action(
            "series",
            &["--series-range", INTERVAL, "--series-range", INTERVAL]
        )
        .is_err()
    );
}
