//! Pure-Rust statistical kernels for shihu (石虎).

use pgrx::prelude::*;

pub fn check_finite_f64(v: f64) -> f64 {
    if v.is_nan() {
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
            "shihu does not accept NaN values in numeric array statistics",
            "Filter out NaN values before calling shihu_* functions."
        );
    }
    v
}

pub fn sort_f64(vals: &mut [f64]) {
    vals.sort_by(|a, b| a.total_cmp(b));
}

/// Type-7 linear interpolation quantile (matches SQL percentile_cont, NumPy linear, R type=7).
/// Assumes `sorted` is non-empty and sorted ascending without NaN.
pub fn quantile_sorted(sorted: &[f64], p: f64) -> f64 {
    if !p.is_finite() || !(0.0..=1.0).contains(&p) {
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
            format!("percentile p must be between 0.0 and 1.0, got {p}"),
            "Pass a fraction in [0.0, 1.0], e.g. 0.5 for median or 0.95 for P95."
        );
    }
    let n = sorted.len();
    if n == 1 {
        return sorted[0];
    }
    let h = p * ((n - 1) as f64);
    let lo = h.floor() as usize;
    let hi = h.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = h - (lo as f64);
        sorted[lo] + frac * (sorted[hi] - sorted[lo])
    }
}

/// Welford one-pass mean and M2 (sum of squared deviations).
pub fn welford_stats(vals: &[f64]) -> Option<(f64, f64, f64)> {
    let n = vals.len();
    if n == 0 {
        return None;
    }
    let mut sum = 0.0_f64;
    let mut mean = 0.0_f64;
    let mut m2 = 0.0_f64;
    for (i, &x) in vals.iter().enumerate() {
        sum += x;
        let k = (i + 1) as f64;
        let delta = x - mean;
        mean += delta / k;
        let delta2 = x - mean;
        m2 += delta * delta2;
    }
    Some((sum, mean, m2))
}

pub fn var_samp(vals: &[f64]) -> Option<f64> {
    if vals.len() < 2 {
        return None;
    }
    let (_, _, m2) = welford_stats(vals)?;
    Some(m2 / ((vals.len() - 1) as f64))
}

pub fn var_pop(vals: &[f64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    let (_, _, m2) = welford_stats(vals)?;
    Some(m2 / (vals.len() as f64))
}

pub fn mad_f64(vals: &mut [f64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    sort_f64(vals);
    let med = quantile_sorted(vals, 0.5);
    let mut devs: Vec<f64> = vals.iter().map(|&x| (x - med).abs()).collect();
    sort_f64(&mut devs);
    Some(quantile_sorted(&devs, 0.5))
}

pub fn trimmed_mean_f64(vals: &mut [f64], proportion: f64) -> Option<f64> {
    if !proportion.is_finite() || !(0.0..0.5).contains(&proportion) {
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
            format!("trim proportion must be in [0.0, 0.5), got {proportion}"),
            "Use e.g. 0.1 to trim 10% from each tail."
        );
    }
    let n = vals.len();
    if n == 0 {
        return None;
    }
    sort_f64(vals);
    let cut = ((n as f64) * proportion).floor() as usize;
    if cut * 2 >= n {
        return None;
    }
    let slice = &vals[cut..(n - cut)];
    let sum: f64 = slice.iter().sum();
    Some(sum / (slice.len() as f64))
}

/// Deterministic mode from a sorted slice: returns smallest value on tie.
pub fn mode_sorted_ord<T: Ord + Clone>(sorted: &[T]) -> Option<T> {
    if sorted.is_empty() {
        return None;
    }
    let mut best_val = &sorted[0];
    let mut best_cnt = 1usize;
    let mut cur_val = &sorted[0];
    let mut cur_cnt = 1usize;
    for v in &sorted[1..] {
        if v == cur_val {
            cur_cnt += 1;
        } else {
            if cur_cnt > best_cnt {
                best_cnt = cur_cnt;
                best_val = cur_val;
            }
            cur_val = v;
            cur_cnt = 1;
        }
    }
    if cur_cnt > best_cnt {
        best_val = cur_val;
    }
    Some(best_val.clone())
}

pub fn mode_sorted_f64(sorted: &[f64]) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let mut best_val = sorted[0];
    let mut best_cnt = 1usize;
    let mut cur_val = sorted[0];
    let mut cur_cnt = 1usize;
    for &v in &sorted[1..] {
        if v.to_bits() == cur_val.to_bits() || v == cur_val {
            cur_cnt += 1;
        } else {
            if cur_cnt > best_cnt {
                best_cnt = cur_cnt;
                best_val = cur_val;
            }
            cur_val = v;
            cur_cnt = 1;
        }
    }
    if cur_cnt > best_cnt {
        best_val = cur_val;
    }
    Some(best_val)
}

pub struct HistBin {
    pub bin_index: i32,
    pub bin_low: f64,
    pub bin_high: f64,
    pub count: i64,
    pub proportion: f64,
}

/// Equal-width histogram matching numpy.histogram semantics:
/// bins 1..bins-1 are [low, high), final bin is [low, high].
pub fn compute_histogram(
    vals: &[f64],
    bins: i32,
    bounds: Option<(f64, f64)>,
) -> Vec<HistBin> {
    if bins < 1 {
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
            format!("bins must be >= 1, got {bins}"),
            "Pass a positive integer bin count, e.g. 10."
        );
    }
    if vals.is_empty() {
        return Vec::new();
    }

    let (lo, hi) = match bounds {
        Some((a, b)) => {
            if !a.is_finite() || !b.is_finite() || a > b {
                ereport!(
                    PgLogLevel::ERROR,
                    PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                    format!("invalid histogram bounds [{a}, {b}]"),
                    "Ensure min_val and max_val are finite and min_val <= max_val."
                );
            }
            (a, b)
        }
        None => {
            let mut mn = vals[0];
            let mut mx = vals[0];
            for &v in &vals[1..] {
                if v < mn {
                    mn = v;
                }
                if v > mx {
                    mx = v;
                }
            }
            (mn, mx)
        }
    };

    let b = bins as usize;
    let mut counts = vec![0i64; b];

    if (hi - lo) == 0.0 {
        let mut inside = 0i64;
        for &v in vals {
            if v == lo {
                inside += 1;
            }
        }
        counts[0] = inside;
        let denom = inside as f64;
        return (0..b)
            .map(|i| HistBin {
                bin_index: (i + 1) as i32,
                bin_low: lo,
                bin_high: hi,
                count: counts[i],
                proportion: if denom > 0.0 { (counts[i] as f64) / denom } else { 0.0 },
            })
            .collect();
    }

    let width = (hi - lo) / (b as f64);
    let mut in_range_total = 0i64;
    for &v in vals {
        if v < lo || v > hi {
            continue;
        }
        in_range_total += 1;
        let idx = if v == hi {
            b - 1
        } else {
            let raw = ((v - lo) / width).floor() as isize;
            raw.clamp(0, (b - 1) as isize) as usize
        };
        counts[idx] += 1;
    }

    let denom = in_range_total as f64;
    (0..b)
        .map(|i| {
            let bin_low = lo + (i as f64) * width;
            let bin_high = if i + 1 == b { hi } else { lo + ((i + 1) as f64) * width };
            HistBin {
                bin_index: (i + 1) as i32,
                bin_low,
                bin_high,
                count: counts[i],
                proportion: if denom > 0.0 { (counts[i] as f64) / denom } else { 0.0 },
            }
        })
        .collect()
}

pub struct SummaryRow {
    pub count: i64,
    pub null_count: i64,
    pub sum: Option<f64>,
    pub mean: Option<f64>,
    pub stddev_samp: Option<f64>,
    pub min: Option<f64>,
    pub q1: Option<f64>,
    pub median: Option<f64>,
    pub q3: Option<f64>,
    pub max: Option<f64>,
}

pub fn compute_summary(vals: &mut [f64], null_count: i64) -> SummaryRow {
    let n = vals.len() as i64;
    if vals.is_empty() {
        return SummaryRow {
            count: 0,
            null_count,
            sum: None,
            mean: None,
            stddev_samp: None,
            min: None,
            q1: None,
            median: None,
            q3: None,
            max: None,
        };
    }
    let (sum, mean, m2) = welford_stats(vals).unwrap();
    let stddev_samp = if vals.len() >= 2 {
        Some((m2 / ((vals.len() - 1) as f64)).sqrt())
    } else {
        None
    };
    sort_f64(vals);
    SummaryRow {
        count: n,
        null_count,
        sum: Some(sum),
        mean: Some(mean),
        stddev_samp,
        min: Some(vals[0]),
        q1: Some(quantile_sorted(vals, 0.25)),
        median: Some(quantile_sorted(vals, 0.50)),
        q3: Some(quantile_sorted(vals, 0.75)),
        max: Some(vals[vals.len() - 1]),
    }
}


/// Streaming Welford accumulator (zero heap allocation).
pub struct WelfordAcc {
    pub count: i64,
    pub mean: f64,
    pub m2: f64,
}

impl WelfordAcc {
    #[inline]
    pub fn new() -> Self {
        Self { count: 0, mean: 0.0, m2: 0.0 }
    }

    #[inline]
    pub fn push(&mut self, x: f64) {
        self.count += 1;
        let delta = x - self.mean;
        self.mean += delta / (self.count as f64);
        let delta2 = x - self.mean;
        self.m2 += delta * delta2;
    }

    #[inline]
    pub fn var_samp(&self) -> Option<f64> {
        if self.count < 2 { None } else { Some(self.m2 / ((self.count - 1) as f64)) }
    }

    #[inline]
    pub fn var_pop(&self) -> Option<f64> {
        if self.count == 0 { None } else { Some(self.m2 / (self.count as f64)) }
    }
}

/// Exact Type-7 median in O(n) average time using introselect (no full sort).
pub fn median_in_place(vals: &mut [f64]) -> Option<f64> {
    let n = vals.len();
    if n == 0 {
        return None;
    }
    let mid = n / 2;
    let (left, hi, _) = vals.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    if n % 2 == 1 {
        Some(*hi)
    } else {
        let lo = left.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        Some(lo + (*hi - lo) * 0.5)
    }
}
