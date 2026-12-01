//! CSS's timing functions, which but-ui's transitions ride, for motion drawn at
//! [`clock::now`](crate::clock::now).

/// CSS's `ease`, which but-ui's transitions ride: a cubic Bézier through (0.25, 0.1) and
/// (0.25, 1), at `x` of the way through its time.
pub fn ease(x: f32) -> f32 {
    let t = solve(x, |t| bezier(t, 0.25, 0.25));
    bezier(t, 0.1, 1.)
}

/// CSS's `ease-out`, a cubic Bézier through (0, 0) and (0.58, 1), at `x` of the way through
/// its time.
pub fn ease_out(x: f32) -> f32 {
    let t = solve(x, |t| bezier(t, 0., 0.58));
    bezier(t, 0., 1.)
}

/// How far through its time [`ease`] is at `y`, as it climbs all the way.
pub fn unease(y: f32) -> f32 {
    let t = solve(y, |t| bezier(t, 0.1, 1.));
    bezier(t, 0.25, 0.25)
}

/// A coordinate of a cubic Bézier from 0 to 1 at `t`, its control points' at `a` and `b`.
pub fn bezier(t: f32, a: f32, b: f32) -> f32 {
    let u = 1. - t;
    3. * u * u * t * a + 3. * u * t * t * b + t * t * t
}

/// Where between 0 and 1 `f`, which climbs, reaches `target`, by halving.
pub fn solve(target: f32, f: impl Fn(f32) -> f32) -> f32 {
    let (mut low, mut high) = (0., 1.);
    for _ in 0..24 {
        let mid = (low + high) / 2.;
        match f(mid) < target {
            true => low = mid,
            false => high = mid,
        }
    }
    (low + high) / 2.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_runs_from_shut_to_open_as_css_does() {
        assert!(ease(0.).abs() < 1e-4, "it starts where it was");
        assert!((ease(1.) - 1.).abs() < 1e-4, "it ends where it's going");
        // CSS's `ease` is most of the way there by half its time.
        assert!(
            (ease(0.5) - 0.8024).abs() < 1e-3,
            "it sets out quickly and eases in"
        );
    }

    #[test]
    fn unease_finds_where_ease_is() {
        for x in [0.1, 0.3, 0.5, 0.9] {
            assert!(
                (unease(ease(x)) - x).abs() < 1e-3,
                "a move turned back finds where it was along its way"
            );
        }
    }
}
