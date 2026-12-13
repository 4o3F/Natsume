//! Page counts of the announcement band under the headless testing backend.
//! The band packs whole incidents into pages, so the count shows where blocks were moved.

use super::{IncidentBlock, SessionWindow};
use slint::ComponentHandle as _;

fn window() -> Result<SessionWindow, slint::PlatformError> {
    i_slint_backend_testing::init_no_event_loop();
    let window = SessionWindow::new()?;
    window
        .window()
        .set_size(slint::PhysicalSize::new(1920, 1080));
    window.set_waiting_visible(true);
    window.set_announcement_visible(true);
    Ok(window)
}

fn block(heading: &str, message: &str) -> IncidentBlock {
    IncidentBlock {
        heading: heading.into(),
        message: message.into(),
    }
}

fn pages(window: &SessionWindow, blocks: Vec<IncidentBlock>) -> i32 {
    window.set_announcement_incidents(slint::ModelRc::new(slint::VecModel::from(blocks)));
    window.get_announcement_pages()
}

/// A message of `words` short words, which wraps into several lines.
fn words(words: usize) -> String {
    "word ".repeat(words)
}

#[test]
fn small_incidents_share_one_page() -> Result<(), slint::PlatformError> {
    let window = window()?;
    assert_eq!(
        pages(&window, vec![block("A", "one"), block("B", "two")]),
        1
    );
    Ok(())
}

#[test]
fn an_incident_that_does_not_fit_the_rest_moves_whole_to_the_next_page()
-> Result<(), slint::PlatformError> {
    let window = window()?;
    // Each 60-word incident fills about 60% of a page: packed line by line the three
    // would need two pages, but none may be split, so each gets its own page.
    let sixty_words = || block("A", &words(60));
    assert_eq!(pages(&window, vec![sixty_words()]), 1);
    assert_eq!(
        pages(&window, vec![sixty_words(), sixty_words(), sixty_words()]),
        3
    );
    Ok(())
}

#[test]
fn an_overlong_incident_continues_across_pages_without_blank_pages()
-> Result<(), slint::PlatformError> {
    let window = window()?;
    // Each incident is longer than a page, so it continues in the next page's lines.
    let long = pages(&window, vec![block("A", &words(20_000))]);
    let longer = pages(&window, vec![block("A", &words(40_000))]);
    assert!(long > 1);
    assert!(longer >= 2 * long - 1 && longer <= 2 * long + 1);
    Ok(())
}

#[test]
fn no_incidents_add_no_pages() -> Result<(), slint::PlatformError> {
    let window = window()?;
    assert_eq!(pages(&window, Vec::new()), 0);
    Ok(())
}

#[derive(Debug, snafu::Snafu)]
enum MeterError {
    #[snafu(display("the Slint source has no LineMeter {name}"))]
    Missing { name: &'static str },
    #[snafu(display("LineMeter lines is not an integer"))]
    Lines { source: std::num::ParseIntError },
}

/// One `out property` literal of the `LineMeter` global in the Slint source.
fn line_meter_literal(name: &'static str) -> Result<&'static str, MeterError> {
    let source = include_str!("../../ui/session_agent.slint");
    let global = source
        .split("global LineMeter {")
        .nth(1)
        .and_then(|rest| rest.split_once("\n}"))
        .map(|(body, _)| body);
    let prefix = format!(
        "out property <{}> ",
        if name == "lines" { "int" } else { "string" }
    );
    global
        .into_iter()
        .flat_map(str::lines)
        .find_map(|line| {
            line.trim()
                .strip_prefix(&prefix)?
                .strip_prefix(name)?
                .strip_prefix(':')
        })
        .map(|value| value.trim().trim_end_matches(';').trim_matches('"'))
        .ok_or(MeterError::Missing { name })
}

#[test]
fn line_meter_text_has_exactly_the_counted_lines() -> Result<(), MeterError> {
    let lines: usize = line_meter_literal("lines")?
        .parse()
        .map_err(|source| MeterError::Lines { source })?;
    let text = line_meter_literal("text")?;
    assert_eq!(text.matches("\\n").count() + 1, lines);
    assert!(
        text.split("\\n").all(|line| line == "H"),
        "every measured line must be one H"
    );
    Ok(())
}
