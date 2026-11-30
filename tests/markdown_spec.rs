//! Differential check against the old pipeline (the pre-port renderer) for
//! the CommonMark 0.31.2 spec examples.
//!
//! Fixture `tests/fixtures/markdown/spec_0_31_2_oracle.json` holds, for each
//! example, the markdown source (`text`) and the HTML the old pipeline produced
//! (`html`). The spec examples come from
//! https://spec.commonmark.org/0.31.2/spec.json (CC BY-SA 3.0); the `html` values
//! are oracle output, not the spec's own expected HTML.

use lun::json;
use lun::markdown::render_markdown;

const FIXTURE: &str = include_str!("fixtures/markdown/spec_0_31_2_oracle.json");

#[test]
fn spec_examples_match_old_pipeline_byte_for_byte() {
    let doc = json::from_str(FIXTURE).expect("fixture parses");
    let cases = doc.as_array().expect("fixture is an array");
    let mut mismatches = Vec::new();
    for case in cases {
        let id = case.as_object().and_then(|m| m.get("id")).and_then(|v| v.as_str()).unwrap_or("?");
        let text = case.as_object().and_then(|m| m.get("text")).and_then(|v| v.as_str()).expect("text");
        let want = case.as_object().and_then(|m| m.get("html")).and_then(|v| v.as_str()).expect("html");
        let got = render_markdown(text);
        if got != want {
            mismatches.push(format!("{id}: want {want:?} got {got:?}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} spec examples differ:\n{}",
        mismatches.len(),
        cases.len(),
        mismatches.join("\n")
    );
    assert_eq!(cases.len(), 652, "fixture size");
}
