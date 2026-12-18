//! Compile-time bridge between Rust records and their documented Luau view.
//! Keep the declarations readable by external editors without a build step.
use super::{equal, next_line};
use crate::{
    debug_trace::{
        DebugTrace, TraceColor, TraceCurve, TraceHLine, TraceLog, TraceMarker, TraceMarkers,
        TraceStyle, TraceVLine,
    },
    preprocess::{ChannelSamples, Samples, StaticPointParams},
    types::Time,
};
use chrono::NaiveDateTime;
use std::collections::BTreeSet;

const fn declaration(rest: &mut &'static str) -> &'static str {
    while !rest.is_empty() {
        let line = next_line(rest);
        if !line.is_empty() && !matches!(line.as_bytes(), [b'-', b'-', ..]) {
            return line;
        }
    }
    panic!("missing record in defs.d.luau")
}

// Exhaustive destructuring catches new or renamed fields. The tuple checks
// their Rust types, even for non-1:1 mappings like TraceLog.message.
macro_rules! record {
    ($rest:ident, $rust:ident, $header:literal, {$($field:ident: $ty:ty => $luau:expr),+ $(,)?} $(, internal: $hidden:ident)?) => {{
        const _: fn($rust) = |value| {
            let $rust { $($field,)+ $($hidden: _,)? } = value;
            let _: ($($ty,)+) = ($($field,)+);
        };
        assert!(equal(declaration(&mut $rest), $header), concat!("missing or misplaced ", stringify!($rust)));
        $(assert!(equal(declaration(&mut $rest), concat!(stringify!($field), ": ", $luau, ",")),
            concat!("stale defs.d.luau: ", stringify!($rust), ".", stringify!($field)));)+
        assert!(equal(declaration(&mut $rest), "}"), concat!("unexpected field: ", stringify!($rust)));
    }};
}

pub(super) const fn check_records(mut rest: &'static str) -> &'static str {
    record!(rest, ChannelSamples, "export type Channel = {", {
        samples: Samples => "{number}", delay: usize => "number",
    });
    assert!(
        equal(declaration(&mut rest), "export type Frame = {")
            && equal(declaration(&mut rest), "[number]: Channel,")
            && equal(declaration(&mut rest), "}"),
        "stale Frame in defs.d.luau"
    );
    record!(rest, StaticPointParams, "declare static_params: {", {
        hv: f32 => "number", start_time: NaiveDateTime => "string",
        acquisition_time: Time => "number", frame_len: Time => "number",
        bad_blocks: BTreeSet<usize> => "{number}",
    });
    record!(rest, TraceColor, "export type TraceColor = {", {
        r: f32 => "number", g: f32 => "number", b: f32 => "number",
    });
    macro_rules! line {
        ($name:ident, $header:literal, $field:ident: $ty:ty => $value:literal $(, $internal:ident)?) => {
            record!(rest, $name, $header, {
                $field: $ty => $value,
                name: Option<String> => "string?", channel: Option<u8> => "number?",
                style: Option<TraceStyle> => r#"("solid" | "dashed" | "dotted")?"#,
                color: Option<TraceColor> => "TraceColor?",
            } $(, internal: $internal)?)
        };
    }
    line!(TraceCurve, "export type TraceCurve = {", points: Vec<[f64; 2]> => "{{number}}");
    line!(TraceHLine, "export type TraceHLine = {", y: f64 => "number", color_role);
    line!(TraceVLine, "export type TraceVLine = {", x: f64 => "number");
    record!(rest, TraceMarkers, "export type TraceMarkers = {", {
        points: Vec<[f64; 2]> => "{{number}}", name: Option<String> => "string?",
        channel: Option<u8> => "number?",
        shape: Option<TraceMarker> => r#"("diamond" | "circle" | "square")?"#,
        filled: Option<bool> => "boolean?", color: Option<TraceColor> => "TraceColor?",
    });
    record!(rest, TraceLog, "export type TraceLog = {", {
        message: String => "any", timestamp: Option<String> => "string?",
    });
    record!(rest, DebugTrace, "export type DebugTrace = {", {
        curves: Option<Vec<TraceCurve>> => "{TraceCurve}?",
        hlines: Option<Vec<TraceHLine>> => "{TraceHLine}?",
        vlines: Option<Vec<TraceVLine>> => "{TraceVLine}?",
        markers: Option<Vec<TraceMarkers>> => "{TraceMarkers}?",
        stdout: Option<Vec<TraceLog>> => "{TraceLog}?",
    });
    assert!(
        equal(declaration(&mut rest), "declare host: {"),
        "missing declare host in defs.d.luau"
    );
    rest
}

#[test]
#[should_panic(expected = "ChannelSamples.delay")]
fn rejects_changed_field_type() {
    check_records("export type Channel = {\nsamples: {number},\ndelay: string,\n}");
}
