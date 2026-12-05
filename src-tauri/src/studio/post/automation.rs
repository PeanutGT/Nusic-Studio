//! Volume automation (milestone E5): a gain envelope drawn as points.
//!
//! Between two points the gain moves in a straight line in dB (so a ramp sounds even); before the
//! first point it holds the first point's value and after the last one the last value. The same
//! envelope code runs in the editor (an edit op over one take) and in the mixer (per track, on
//! the mix timeline), so preview and export agree.

use serde::{Deserialize, Serialize};

pub const MAX_POINTS: usize = 256;
/// Range a point may take. The bottom is quiet enough to count as silence for ducking and fades.
pub const DB_RANGE: (f64, f64) = (-60.0, 12.0);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Seconds on the timeline the envelope runs on.
    pub t: f64,
    pub db: f64,
}

/// Points must be in time order (equal times make a step) and inside `DB_RANGE`.
pub fn validate(points: &[Point]) -> Result<(), String> {
    if points.is_empty() {
        return Err("volume automation needs at least one point".into());
    }
    if points.len() > MAX_POINTS {
        return Err(format!("too many automation points ({}, at most {MAX_POINTS})", points.len()));
    }
    let mut last = 0.0;
    for p in points {
        if !p.t.is_finite() || p.t < 0.0 {
            return Err(format!("bad automation time {}", p.t));
        }
        if p.t < last {
            return Err("automation points must be in time order".into());
        }
        if !p.db.is_finite() || p.db < DB_RANGE.0 || p.db > DB_RANGE.1 {
            return Err(format!("automation level {} dB is outside {}..{} dB", p.db, DB_RANGE.0, DB_RANGE.1));
        }
        last = p.t;
    }
    Ok(())
}

/// Envelope value in dB at `t` seconds.
pub fn db_at(points: &[Point], t: f64) -> f64 {
    let Some(first) = points.first() else { return 0.0 };
    if t < first.t {
        return first.db;
    }
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t < b.t {
            let span = b.t - a.t;
            return if span <= 0.0 { b.db } else { a.db + (b.db - a.db) * (t - a.t) / span };
        }
    }
    points[points.len() - 1].db
}

/// True when the envelope changes nothing (no points, or every point at 0 dB).
pub fn is_flat(points: &[Point]) -> bool {
    points.iter().all(|p| p.db == 0.0)
}

/// Scale `frames` (which start at `t0` seconds on the envelope's timeline) by the envelope.
/// The gain is computed per frame: cheap next to decoding, and exact at the points.
pub fn apply(frames: &mut [[f32; 2]], sr: u32, points: &[Point], t0: f64) {
    if is_flat(points) {
        return;
    }
    let sr = sr as f64;
    // Walk the segments alongside the frames instead of searching for each one.
    let mut seg = 0usize;
    for (i, f) in frames.iter_mut().enumerate() {
        let t = t0 + i as f64 / sr;
        while seg + 1 < points.len() && t >= points[seg + 1].t {
            seg += 1;
        }
        let db = if t < points[0].t {
            points[0].db
        } else if seg + 1 >= points.len() {
            points[points.len() - 1].db
        } else {
            let (a, b) = (points[seg], points[seg + 1]);
            let span = b.t - a.t;
            if span <= 0.0 { b.db } else { a.db + (b.db - a.db) * (t - a.t) / span }
        };
        let g = 10f64.powf(db / 20.0) as f32;
        f[0] *= g;
        f[1] *= g;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(t: f64, db: f64) -> Point {
        Point { t, db }
    }

    #[test]
    fn holds_outside_the_points_and_ramps_in_db_between() {
        let pts = [p(1.0, 0.0), p(3.0, -20.0)];
        assert_eq!(db_at(&pts, 0.0), 0.0);
        assert_eq!(db_at(&pts, 2.0), -10.0);
        assert_eq!(db_at(&pts, 9.0), -20.0);
    }

    #[test]
    fn equal_times_make_a_step() {
        let pts = [p(1.0, 0.0), p(1.0, -12.0), p(2.0, -12.0)];
        assert_eq!(db_at(&pts, 0.999), 0.0);
        assert_eq!(db_at(&pts, 1.0), -12.0);
        let mut f = vec![[1.0f32, 1.0]; 2000];
        apply(&mut f, 1000, &pts, 0.0);
        assert_eq!(f[999][0], 1.0);
        assert!((f[1000][0] - 10f32.powf(-0.6)).abs() < 1e-6);
    }

    #[test]
    fn apply_matches_db_at_and_respects_the_start_offset() {
        let pts = [p(10.0, 0.0), p(12.0, -6.0)];
        let mut f = vec![[1.0f32, 0.5]; 3000];
        apply(&mut f, 1000, &pts, 10.0); // these frames start at 10 s
        for i in [0usize, 500, 1000, 1999, 2500] {
            let want = 10f64.powf(db_at(&pts, 10.0 + i as f64 / 1000.0) / 20.0) as f32;
            assert!((f[i][0] - want).abs() < 1e-6, "frame {i}");
            assert!((f[i][1] - want * 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn a_flat_envelope_changes_nothing() {
        let mut f = vec![[0.3f32, -0.3]; 100];
        apply(&mut f, 1000, &[p(0.0, 0.0), p(5.0, 0.0)], 0.0);
        assert!(f.iter().all(|x| *x == [0.3, -0.3]));
    }

    #[test]
    fn bad_points_are_refused() {
        assert!(validate(&[]).is_err());
        assert!(validate(&[p(2.0, 0.0), p(1.0, 0.0)]).is_err());
        assert!(validate(&[p(-1.0, 0.0)]).is_err());
        assert!(validate(&[p(0.0, 20.0)]).is_err());
        assert!(validate(&[p(0.0, f64::NAN)]).is_err());
        assert!(validate(&vec![p(0.0, 0.0); MAX_POINTS + 1]).is_err());
        assert!(validate(&[p(0.0, -60.0), p(0.0, 12.0)]).is_ok());
    }
}
