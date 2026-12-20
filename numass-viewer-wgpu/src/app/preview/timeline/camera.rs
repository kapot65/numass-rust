use std::ops::Range;

type Window = Range<i128>;

fn fit(domain: &Window, start: i128, span: i128) -> Window {
    let start = start.clamp(domain.start, domain.end - span);
    start..start + span
}

pub(super) fn follow(window: &Window, domain: &Window, time: i128) -> Window {
    if window.contains(&time) {
        return window.clone();
    }
    let span = window.end - window.start;
    fit(domain, time - span / 2, span)
}

pub(super) fn zoom(window: &Window, domain: &Window, anchor: f64, factor: f64) -> Window {
    let old = window.end - window.start;
    let span = ((old as f64 * factor).round() as i128).clamp(1, domain.end - domain.start);
    let shift = ((old - span) as f64 * anchor).round() as i128;
    fit(domain, window.start + shift, span)
}

pub(super) fn pan(window: &Window, domain: &Window, fraction: f64) -> Window {
    let span = window.end - window.start;
    fit(
        domain,
        window.start + (span as f64 * fraction).round() as i128,
        span,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_only_outside_preserves_span_at_both_ends() {
        let full = -50..1000;
        let view = 200..300;
        assert_eq!(follow(&view, &full, 200), view);
        assert_eq!(follow(&view, &full, 299), view);
        assert!(follow(&view, &full, 300).contains(&300));
        assert_eq!(follow(&view, &full, -45), -50..50);
        assert_eq!(follow(&view, &full, 997), 900..1000);
    }

    #[test]
    fn mouse_anchor_and_pan_keep_nanoseconds_above_float_precision() {
        let t = 1_i128 << 63;
        let full = t - 50..t + 200;
        let view = t..t + 100;
        assert_eq!(zoom(&view, &full, 0.2, 0.5), t + 10..t + 60);
        assert_eq!(zoom(&view, &full, 0.2, 5.), full);
        assert_eq!(pan(&view, &full, 0.03), t + 3..t + 103);
        assert_eq!(pan(&view, &full, -1.), t - 50..t + 50);
    }
}
