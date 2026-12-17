mod numeric_fast;
mod stats;

use crate::stats::{
    check_finite_f64, compute_histogram, compute_summary, mad_f64, mode_sorted_f64, mode_sorted_ord,
    median_in_place, quantile_sorted, sort_f64, trimmed_mean_f64, var_pop, var_samp, WelfordAcc,
};
use pgrx::prelude::*;

pgrx::pg_module_magic!();

extension_sql!(
    r#"
CREATE AGGREGATE shihu_concat_agg(anycompatiblearray) (
    SFUNC = array_cat,
    STYPE = anycompatiblearray
);
"#,
    name = "shihu_concat_agg",
    finalize
);

// ---------- Helpers to extract non-null values from PG Arrays ----------

#[inline]
fn for_each_f64(arr: Array<f64>, mut f: impl FnMut(f64)) {
    if let Ok(slice) = arr.as_slice() {
        for &v in slice {
            f(check_finite_f64(v));
        }
        return;
    }
    for item in arr.iter() {
        if let Some(v) = item {
            f(check_finite_f64(v));
        }
    }
}

#[inline]
fn for_each_i64(arr: Array<i64>, mut f: impl FnMut(i64)) {
    if let Ok(slice) = arr.as_slice() {
        for &v in slice {
            f(v);
        }
        return;
    }
    for item in arr.iter() {
        if let Some(v) = item {
            f(v);
        }
    }
}

#[inline]
fn for_each_i32(arr: Array<i32>, mut f: impl FnMut(i32)) {
    if let Ok(slice) = arr.as_slice() {
        for &v in slice {
            f(v);
        }
        return;
    }
    for item in arr.iter() {
        if let Some(v) = item {
            f(v);
        }
    }
}

#[inline]
fn for_each_numeric_as_f64(arr: Array<AnyNumeric>, f: impl FnMut(f64)) {
    numeric_fast::for_each_numeric_f64_fast(arr, f);
}

fn extract_f64(arr: Array<f64>) -> (Vec<f64>, i64) {
    if let Ok(slice) = arr.as_slice() {
        for &v in slice {
            check_finite_f64(v);
        }
        return (slice.to_vec(), 0);
    }
    let mut vals = Vec::with_capacity(arr.len());
    let mut nulls = 0i64;
    for item in arr.iter() {
        match item {
            Some(v) => vals.push(check_finite_f64(v)),
            None => nulls += 1,
        }
    }
    (vals, nulls)
}

fn extract_i64(arr: Array<i64>) -> (Vec<i64>, i64) {
    if let Ok(slice) = arr.as_slice() {
        return (slice.to_vec(), 0);
    }
    let mut vals = Vec::with_capacity(arr.len());
    let mut nulls = 0i64;
    for item in arr.iter() {
        match item {
            Some(v) => vals.push(v),
            None => nulls += 1,
        }
    }
    (vals, nulls)
}

fn extract_i32(arr: Array<i32>) -> (Vec<i32>, i64) {
    if let Ok(slice) = arr.as_slice() {
        return (slice.to_vec(), 0);
    }
    let mut vals = Vec::with_capacity(arr.len());
    let mut nulls = 0i64;
    for item in arr.iter() {
        match item {
            Some(v) => vals.push(v),
            None => nulls += 1,
        }
    }
    (vals, nulls)
}

fn extract_numeric_as_f64(arr: Array<AnyNumeric>) -> (Vec<f64>, i64) {
    numeric_fast::extract_numeric_f64_fast(arr)
}

// =========================================================================
// 1. Basic counts & aggregates: count, null_count, sum, mean, min, max, range
// =========================================================================

#[pg_extern(name = "shihu_count", immutable, parallel_safe)]
fn shihu_count_f64(arr: Array<f64>) -> i64 {
    arr.iter().filter(|x| x.is_some()).count() as i64
}
#[pg_extern(name = "shihu_count", immutable, parallel_safe)]
fn shihu_count_i64(arr: Array<i64>) -> i64 {
    arr.iter().filter(|x| x.is_some()).count() as i64
}
#[pg_extern(name = "shihu_count", immutable, parallel_safe)]
fn shihu_count_i32(arr: Array<i32>) -> i64 {
    arr.iter().filter(|x| x.is_some()).count() as i64
}
#[pg_extern(name = "shihu_count", immutable, parallel_safe)]
fn shihu_count_numeric(arr: Array<AnyNumeric>) -> i64 {
    arr.iter().filter(|x| x.is_some()).count() as i64
}

#[pg_extern(name = "shihu_null_count", immutable, parallel_safe)]
fn shihu_null_count_f64(arr: Array<f64>) -> i64 {
    arr.iter().filter(|x| x.is_none()).count() as i64
}
#[pg_extern(name = "shihu_null_count", immutable, parallel_safe)]
fn shihu_null_count_i64(arr: Array<i64>) -> i64 {
    arr.iter().filter(|x| x.is_none()).count() as i64
}
#[pg_extern(name = "shihu_null_count", immutable, parallel_safe)]
fn shihu_null_count_i32(arr: Array<i32>) -> i64 {
    arr.iter().filter(|x| x.is_none()).count() as i64
}
#[pg_extern(name = "shihu_null_count", immutable, parallel_safe)]
fn shihu_null_count_numeric(arr: Array<AnyNumeric>) -> i64 {
    arr.iter().filter(|x| x.is_none()).count() as i64
}

#[pg_extern(name = "shihu_sum", immutable, parallel_safe)]
fn shihu_sum_f64(arr: Array<f64>) -> Option<f64> {
    let mut sum = 0.0f64;
    let mut cnt = 0i64;
    for_each_f64(arr, |v| { sum += v; cnt += 1; });
    if cnt == 0 { None } else { Some(sum) }
}
#[pg_extern(name = "shihu_sum", immutable, parallel_safe)]
fn shihu_sum_i64(arr: Array<i64>) -> Option<AnyNumeric> {
    let mut acc = 0i128;
    let mut cnt = 0i64;
    for_each_i64(arr, |v| { acc += v as i128; cnt += 1; });
    if cnt == 0 { None } else { Some(AnyNumeric::try_from(acc).expect("i128 to AnyNumeric")) }
}
#[pg_extern(name = "shihu_sum", immutable, parallel_safe)]
fn shihu_sum_i32(arr: Array<i32>) -> Option<AnyNumeric> {
    let mut acc = 0i128;
    let mut cnt = 0i64;
    for_each_i32(arr, |v| { acc += v as i128; cnt += 1; });
    if cnt == 0 { None } else { Some(AnyNumeric::try_from(acc).expect("i128 to AnyNumeric")) }
}
#[pg_extern(name = "shihu_sum", immutable, parallel_safe)]
fn shihu_sum_numeric(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    numeric_fast::sum_numeric_fast(arr)
}

#[pg_extern(name = "shihu_mean", immutable, parallel_safe)]
fn shihu_mean_f64(arr: Array<f64>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_f64(arr, |v| acc.push(v));
    if acc.count == 0 { None } else { Some(acc.mean) }
}
#[pg_extern(name = "shihu_mean", immutable, parallel_safe)]
fn shihu_mean_i64(arr: Array<i64>) -> Option<f64> {
    let mut acc = 0i128;
    let mut cnt = 0i64;
    for_each_i64(arr, |v| { acc += v as i128; cnt += 1; });
    if cnt == 0 { None } else { Some((acc as f64) / (cnt as f64)) }
}
#[pg_extern(name = "shihu_mean", immutable, parallel_safe)]
fn shihu_mean_i32(arr: Array<i32>) -> Option<f64> {
    let mut acc = 0i128;
    let mut cnt = 0i64;
    for_each_i32(arr, |v| { acc += v as i128; cnt += 1; });
    if cnt == 0 { None } else { Some((acc as f64) / (cnt as f64)) }
}
#[pg_extern(name = "shihu_mean", immutable, parallel_safe)]
fn shihu_mean_numeric(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    numeric_fast::mean_numeric_fast(arr)
}

#[pg_extern(name = "shihu_min", immutable, parallel_safe)]
fn shihu_min_f64(arr: Array<f64>) -> Option<f64> {
    let mut out: Option<f64> = None;
    for_each_f64(arr, |v| { out = Some(match out { None => v, Some(m) => if v < m { v } else { m } }); });
    out
}
#[pg_extern(name = "shihu_min", immutable, parallel_safe)]
fn shihu_min_i64(arr: Array<i64>) -> Option<i64> {
    let mut out: Option<i64> = None;
    for_each_i64(arr, |v| { out = Some(match out { None => v, Some(m) => m.min(v) }); });
    out
}
#[pg_extern(name = "shihu_min", immutable, parallel_safe)]
fn shihu_min_i32(arr: Array<i32>) -> Option<i32> {
    let mut out: Option<i32> = None;
    for_each_i32(arr, |v| { out = Some(match out { None => v, Some(m) => m.min(v) }); });
    out
}
#[pg_extern(name = "shihu_min", immutable, parallel_safe)]
fn shihu_min_numeric(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    let mut out: Option<AnyNumeric> = None;
    for item in arr.iter() {
        if let Some(v) = item {
            if v.is_nan() {
                ereport!(PgLogLevel::ERROR, PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE, "shihu does not accept NaN values in numeric[] statistics");
            }
            out = Some(match out { None => v, Some(m) => if v < m { v } else { m } });
        }
    }
    out
}

#[pg_extern(name = "shihu_max", immutable, parallel_safe)]
fn shihu_max_f64(arr: Array<f64>) -> Option<f64> {
    let mut out: Option<f64> = None;
    for_each_f64(arr, |v| { out = Some(match out { None => v, Some(m) => if v > m { v } else { m } }); });
    out
}
#[pg_extern(name = "shihu_max", immutable, parallel_safe)]
fn shihu_max_i64(arr: Array<i64>) -> Option<i64> {
    let mut out: Option<i64> = None;
    for_each_i64(arr, |v| { out = Some(match out { None => v, Some(m) => m.max(v) }); });
    out
}
#[pg_extern(name = "shihu_max", immutable, parallel_safe)]
fn shihu_max_i32(arr: Array<i32>) -> Option<i32> {
    let mut out: Option<i32> = None;
    for_each_i32(arr, |v| { out = Some(match out { None => v, Some(m) => m.max(v) }); });
    out
}
#[pg_extern(name = "shihu_max", immutable, parallel_safe)]
fn shihu_max_numeric(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    let mut out: Option<AnyNumeric> = None;
    for item in arr.iter() {
        if let Some(v) = item {
            if v.is_nan() {
                ereport!(PgLogLevel::ERROR, PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE, "shihu does not accept NaN values in numeric[] statistics");
            }
            out = Some(match out { None => v, Some(m) => if v > m { v } else { m } });
        }
    }
    out
}

#[pg_extern(name = "shihu_range", immutable, parallel_safe)]
fn shihu_range_f64(arr: Array<f64>) -> Option<f64> {
    let mut mn = f64::INFINITY;
    let mut mx = f64::NEG_INFINITY;
    let mut cnt = 0i64;
    for_each_f64(arr, |v| { if v < mn { mn = v; } if v > mx { mx = v; } cnt += 1; });
    if cnt == 0 { None } else { Some(mx - mn) }
}
#[pg_extern(name = "shihu_range", immutable, parallel_safe)]
fn shihu_range_i64(arr: Array<i64>) -> Option<AnyNumeric> {
    let mut mn = i64::MAX;
    let mut mx = i64::MIN;
    let mut cnt = 0i64;
    for_each_i64(arr, |v| { if v < mn { mn = v; } if v > mx { mx = v; } cnt += 1; });
    if cnt == 0 { None } else { Some(AnyNumeric::try_from((mx as i128) - (mn as i128)).expect("i128 to AnyNumeric")) }
}
#[pg_extern(name = "shihu_range", immutable, parallel_safe)]
fn shihu_range_i32(arr: Array<i32>) -> Option<i64> {
    let mut mn = i32::MAX;
    let mut mx = i32::MIN;
    let mut cnt = 0i64;
    for_each_i32(arr, |v| { if v < mn { mn = v; } if v > mx { mx = v; } cnt += 1; });
    if cnt == 0 { None } else { Some((mx as i64) - (mn as i64)) }
}
#[pg_extern(name = "shihu_range", immutable, parallel_safe)]
fn shihu_range_numeric(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    let mut mn: Option<AnyNumeric> = None;
    let mut mx: Option<AnyNumeric> = None;
    for item in arr.iter() {
        if let Some(v) = item {
            if v.is_nan() {
                ereport!(PgLogLevel::ERROR, PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE, "shihu does not accept NaN values in numeric[] statistics");
            }
            match (&mut mn, &mut mx) {
                (None, None) => { mn = Some(v.clone()); mx = Some(v); }
                (Some(a), Some(b)) => {
                    if v < *a { *a = v.clone(); }
                    if v > *b { *b = v; }
                }
                _ => unreachable!(),
            }
        }
    }
    Some(mx? - mn?)
}

// =========================================================================
// 2. Quantiles & IQR: median, percentile, percentiles, iqr
// =========================================================================

fn percentiles_impl(mut vals: Vec<f64>, ps: Array<f64>) -> Option<Vec<Option<f64>>> {
    if vals.is_empty() {
        return None;
    }
    sort_f64(&mut vals);
    let out = ps
        .iter()
        .map(|opt_p| opt_p.map(|p| quantile_sorted(&vals, p)))
        .collect();
    Some(out)
}


#[pg_extern(name = "shihu_median", immutable, parallel_safe)]
fn shihu_median_f64(arr: Array<f64>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    median_in_place(&mut vals)
}

#[pg_extern(name = "shihu_percentile", immutable, parallel_safe)]
fn shihu_percentile_f64(arr: Array<f64>, p: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, p))
}

#[pg_extern(name = "shihu_percentiles", immutable, parallel_safe)]
fn shihu_percentiles_f64(arr: Array<f64>, ps: Array<f64>) -> Option<Vec<Option<f64>>> {
    let vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    percentiles_impl(vals, ps)
}

#[pg_extern(name = "shihu_iqr", immutable, parallel_safe)]
fn shihu_iqr_f64(arr: Array<f64>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, 0.75) - quantile_sorted(&vals, 0.25))
}

#[pg_extern(name = "shihu_var_samp", immutable, parallel_safe)]
fn shihu_var_samp_f64(arr: Array<f64>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_f64(arr, |v| acc.push(v));
    acc.var_samp()
}

#[pg_extern(name = "shihu_var_pop", immutable, parallel_safe)]
fn shihu_var_pop_f64(arr: Array<f64>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_f64(arr, |v| acc.push(v));
    acc.var_pop()
}

#[pg_extern(name = "shihu_stddev_samp", immutable, parallel_safe)]
fn shihu_stddev_samp_f64(arr: Array<f64>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_f64(arr, |v| acc.push(v));
    acc.var_samp().map(f64::sqrt)
}

#[pg_extern(name = "shihu_stddev_pop", immutable, parallel_safe)]
fn shihu_stddev_pop_f64(arr: Array<f64>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_f64(arr, |v| acc.push(v));
    acc.var_pop().map(f64::sqrt)
}

#[pg_extern(name = "shihu_mad", immutable, parallel_safe)]
fn shihu_mad_f64(arr: Array<f64>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    mad_f64(&mut vals)
}

#[pg_extern(name = "shihu_trimmed_mean", immutable, parallel_safe)]
fn shihu_trimmed_mean_f64(arr: Array<f64>, proportion: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    trimmed_mean_f64(&mut vals, proportion)
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_f64(
    arr: Array<f64>,
    bins: i32,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    let out = compute_histogram(&vals, bins, None);
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_bounded_f64(
    arr: Array<f64>,
    bins: i32,
    min_val: f64,
    max_val: f64,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<f64>| extract_f64(a).0)(arr);
    let out = compute_histogram(&vals, bins, Some((min_val, max_val)));
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}


#[pg_extern(name = "shihu_median", immutable, parallel_safe)]
fn shihu_median_i64(arr: Array<i64>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    median_in_place(&mut vals)
}

#[pg_extern(name = "shihu_percentile", immutable, parallel_safe)]
fn shihu_percentile_i64(arr: Array<i64>, p: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, p))
}

#[pg_extern(name = "shihu_percentiles", immutable, parallel_safe)]
fn shihu_percentiles_i64(arr: Array<i64>, ps: Array<f64>) -> Option<Vec<Option<f64>>> {
    let vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    percentiles_impl(vals, ps)
}

#[pg_extern(name = "shihu_iqr", immutable, parallel_safe)]
fn shihu_iqr_i64(arr: Array<i64>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, 0.75) - quantile_sorted(&vals, 0.25))
}

#[pg_extern(name = "shihu_var_samp", immutable, parallel_safe)]
fn shihu_var_samp_i64(arr: Array<i64>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_samp(&vals)
}

#[pg_extern(name = "shihu_var_pop", immutable, parallel_safe)]
fn shihu_var_pop_i64(arr: Array<i64>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_pop(&vals)
}

#[pg_extern(name = "shihu_stddev_samp", immutable, parallel_safe)]
fn shihu_stddev_samp_i64(arr: Array<i64>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_samp(&vals).map(f64::sqrt)
}

#[pg_extern(name = "shihu_stddev_pop", immutable, parallel_safe)]
fn shihu_stddev_pop_i64(arr: Array<i64>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_pop(&vals).map(f64::sqrt)
}

#[pg_extern(name = "shihu_mad", immutable, parallel_safe)]
fn shihu_mad_i64(arr: Array<i64>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    mad_f64(&mut vals)
}

#[pg_extern(name = "shihu_trimmed_mean", immutable, parallel_safe)]
fn shihu_trimmed_mean_i64(arr: Array<i64>, proportion: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    trimmed_mean_f64(&mut vals, proportion)
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_i64(
    arr: Array<i64>,
    bins: i32,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    let out = compute_histogram(&vals, bins, None);
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_bounded_i64(
    arr: Array<i64>,
    bins: i32,
    min_val: f64,
    max_val: f64,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<i64>| extract_i64(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    let out = compute_histogram(&vals, bins, Some((min_val, max_val)));
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}


#[pg_extern(name = "shihu_median", immutable, parallel_safe)]
fn shihu_median_i32(arr: Array<i32>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    median_in_place(&mut vals)
}

#[pg_extern(name = "shihu_percentile", immutable, parallel_safe)]
fn shihu_percentile_i32(arr: Array<i32>, p: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, p))
}

#[pg_extern(name = "shihu_percentiles", immutable, parallel_safe)]
fn shihu_percentiles_i32(arr: Array<i32>, ps: Array<f64>) -> Option<Vec<Option<f64>>> {
    let vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    percentiles_impl(vals, ps)
}

#[pg_extern(name = "shihu_iqr", immutable, parallel_safe)]
fn shihu_iqr_i32(arr: Array<i32>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, 0.75) - quantile_sorted(&vals, 0.25))
}

#[pg_extern(name = "shihu_var_samp", immutable, parallel_safe)]
fn shihu_var_samp_i32(arr: Array<i32>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_samp(&vals)
}

#[pg_extern(name = "shihu_var_pop", immutable, parallel_safe)]
fn shihu_var_pop_i32(arr: Array<i32>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_pop(&vals)
}

#[pg_extern(name = "shihu_stddev_samp", immutable, parallel_safe)]
fn shihu_stddev_samp_i32(arr: Array<i32>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_samp(&vals).map(f64::sqrt)
}

#[pg_extern(name = "shihu_stddev_pop", immutable, parallel_safe)]
fn shihu_stddev_pop_i32(arr: Array<i32>) -> Option<f64> {
    let vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    var_pop(&vals).map(f64::sqrt)
}

#[pg_extern(name = "shihu_mad", immutable, parallel_safe)]
fn shihu_mad_i32(arr: Array<i32>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    mad_f64(&mut vals)
}

#[pg_extern(name = "shihu_trimmed_mean", immutable, parallel_safe)]
fn shihu_trimmed_mean_i32(arr: Array<i32>, proportion: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    trimmed_mean_f64(&mut vals, proportion)
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_i32(
    arr: Array<i32>,
    bins: i32,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    let out = compute_histogram(&vals, bins, None);
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_bounded_i32(
    arr: Array<i32>,
    bins: i32,
    min_val: f64,
    max_val: f64,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<i32>| extract_i32(a).0.into_iter().map(|v| v as f64).collect::<Vec<f64>>())(arr);
    let out = compute_histogram(&vals, bins, Some((min_val, max_val)));
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}


#[pg_extern(name = "shihu_median", immutable, parallel_safe)]
fn shihu_median_numeric(arr: Array<AnyNumeric>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    median_in_place(&mut vals)
}

#[pg_extern(name = "shihu_percentile", immutable, parallel_safe)]
fn shihu_percentile_numeric(arr: Array<AnyNumeric>, p: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, p))
}

#[pg_extern(name = "shihu_percentiles", immutable, parallel_safe)]
fn shihu_percentiles_numeric(arr: Array<AnyNumeric>, ps: Array<f64>) -> Option<Vec<Option<f64>>> {
    let vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    percentiles_impl(vals, ps)
}

#[pg_extern(name = "shihu_iqr", immutable, parallel_safe)]
fn shihu_iqr_numeric(arr: Array<AnyNumeric>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    if vals.is_empty() { return None; }
    sort_f64(&mut vals);
    Some(quantile_sorted(&vals, 0.75) - quantile_sorted(&vals, 0.25))
}

#[pg_extern(name = "shihu_var_samp", immutable, parallel_safe)]
fn shihu_var_samp_numeric(arr: Array<AnyNumeric>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_numeric_as_f64(arr, |v| acc.push(v));
    acc.var_samp()
}

#[pg_extern(name = "shihu_var_pop", immutable, parallel_safe)]
fn shihu_var_pop_numeric(arr: Array<AnyNumeric>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_numeric_as_f64(arr, |v| acc.push(v));
    acc.var_pop()
}

#[pg_extern(name = "shihu_stddev_samp", immutable, parallel_safe)]
fn shihu_stddev_samp_numeric(arr: Array<AnyNumeric>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_numeric_as_f64(arr, |v| acc.push(v));
    acc.var_samp().map(f64::sqrt)
}

#[pg_extern(name = "shihu_stddev_pop", immutable, parallel_safe)]
fn shihu_stddev_pop_numeric(arr: Array<AnyNumeric>) -> Option<f64> {
    let mut acc = WelfordAcc::new();
    for_each_numeric_as_f64(arr, |v| acc.push(v));
    acc.var_pop().map(f64::sqrt)
}

#[pg_extern(name = "shihu_mad", immutable, parallel_safe)]
fn shihu_mad_numeric(arr: Array<AnyNumeric>) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    mad_f64(&mut vals)
}

#[pg_extern(name = "shihu_trimmed_mean", immutable, parallel_safe)]
fn shihu_trimmed_mean_numeric(arr: Array<AnyNumeric>, proportion: f64) -> Option<f64> {
    let mut vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    trimmed_mean_f64(&mut vals, proportion)
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_numeric(
    arr: Array<AnyNumeric>,
    bins: i32,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    let out = compute_histogram(&vals, bins, None);
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}

#[pg_extern(name = "shihu_histogram", immutable, parallel_safe)]
fn shihu_histogram_bounded_numeric(
    arr: Array<AnyNumeric>,
    bins: i32,
    min_val: f64,
    max_val: f64,
) -> TableIterator<
    'static,
    (
        name!(bin_index, i32),
        name!(bin_low, f64),
        name!(bin_high, f64),
        name!(count, i64),
        name!(proportion, f64),
    ),
> {
    let vals: Vec<f64> = (|a: Array<AnyNumeric>| extract_numeric_as_f64(a).0)(arr);
    let out = compute_histogram(&vals, bins, Some((min_val, max_val)));
    TableIterator::new(out.into_iter().map(|b| {
        (b.bin_index, b.bin_low, b.bin_high, b.count, b.proportion)
    }))
}

// =========================================================================
// 3. Weighted Mean (values, weights)
// =========================================================================

fn weighted_mean_pairs(pairs: impl Iterator<Item = (Option<f64>, Option<f64>)>, vlen: usize, wlen: usize) -> Option<f64> {
    if vlen != wlen {
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_ARRAY_ELEMENT_ERROR,
            format!("values length ({vlen}) does not match weights length ({wlen})"),
            "Pass values and weights arrays of equal length."
        );
    }
    let mut num = 0.0_f64;
    let mut den = 0.0_f64;
    for (ov, ow) in pairs {
        if let (Some(v), Some(w)) = (ov, ow) {
            let v = check_finite_f64(v);
            let w = check_finite_f64(w);
            if !w.is_finite() || w < 0.0 {
                ereport!(
                    PgLogLevel::ERROR,
                    PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                    format!("weights must be finite and non-negative, got {w}"),
                    "Ensure all non-NULL weights are >= 0."
                );
            }
            num += v * w;
            den += w;
        }
    }
    if den == 0.0 {
        None
    } else {
        Some(num / den)
    }
}

#[pg_extern(name = "shihu_weighted_mean", immutable, parallel_safe)]
fn shihu_wmean_f64(values: Array<f64>, weights: Array<f64>) -> Option<f64> {
    let (vl, wl) = (values.len(), weights.len());
    weighted_mean_pairs(values.iter().zip(weights.iter()), vl, wl)
}

#[pg_extern(name = "shihu_weighted_mean", immutable, parallel_safe)]
fn shihu_wmean_i64(values: Array<i64>, weights: Array<f64>) -> Option<f64> {
    let (vl, wl) = (values.len(), weights.len());
    weighted_mean_pairs(
        values.iter().map(|v| v.map(|x| x as f64)).zip(weights.iter()),
        vl,
        wl,
    )
}

#[pg_extern(name = "shihu_weighted_mean", immutable, parallel_safe)]
fn shihu_wmean_i32(values: Array<i32>, weights: Array<f64>) -> Option<f64> {
    let (vl, wl) = (values.len(), weights.len());
    weighted_mean_pairs(
        values.iter().map(|v| v.map(|x| x as f64)).zip(weights.iter()),
        vl,
        wl,
    )
}

#[pg_extern(name = "shihu_weighted_mean", immutable, parallel_safe)]
fn shihu_wmean_numeric_f64(values: Array<AnyNumeric>, weights: Array<f64>) -> Option<f64> {
    numeric_fast::weighted_mean_numeric_f64_fast(values, weights)
}

#[pg_extern(name = "shihu_weighted_mean", immutable, parallel_safe)]
fn shihu_wmean_numeric_exact(
    values: Array<AnyNumeric>,
    weights: Array<AnyNumeric>,
) -> Option<AnyNumeric> {
    if values.len() != weights.len() {
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_ARRAY_ELEMENT_ERROR,
            format!(
                "values length ({}) does not match weights length ({})",
                values.len(),
                weights.len()
            ),
            "Pass values and weights arrays of equal length."
        );
    }
    let zero = AnyNumeric::try_from(0i64).unwrap();
    let mut num = zero.clone();
    let mut den = zero.clone();
    for (ov, ow) in values.iter().zip(weights.iter()) {
        if let (Some(v), Some(w)) = (ov, ow) {
            if v.is_nan() || w.is_nan() {
                ereport!(
                    PgLogLevel::ERROR,
                    PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                    "shihu does not accept NaN values in numeric[] weighted mean"
                );
            }
            if w < zero {
                ereport!(
                    PgLogLevel::ERROR,
                    PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                    "weights must be non-negative",
                    "Ensure all non-NULL weights are >= 0."
                );
            }
            num = num + (v * w.clone());
            den = den + w;
        }
    }
    if den == zero {
        None
    } else {
        Some(num / den)
    }
}

// =========================================================================
// 4. Mode (deterministic: smallest value on tie)
// =========================================================================

#[pg_extern(name = "shihu_mode", immutable, parallel_safe)]
fn shihu_mode_f64(arr: Array<f64>) -> Option<f64> {
    let (mut vals, _) = extract_f64(arr);
    sort_f64(&mut vals);
    mode_sorted_f64(&vals)
}

#[pg_extern(name = "shihu_mode", immutable, parallel_safe)]
fn shihu_mode_i64(arr: Array<i64>) -> Option<i64> {
    let (mut vals, _) = extract_i64(arr);
    vals.sort_unstable();
    mode_sorted_ord(&vals)
}

#[pg_extern(name = "shihu_mode", immutable, parallel_safe)]
fn shihu_mode_i32(arr: Array<i32>) -> Option<i32> {
    let (mut vals, _) = extract_i32(arr);
    vals.sort_unstable();
    mode_sorted_ord(&vals)
}

#[pg_extern(name = "shihu_mode", immutable, parallel_safe)]
fn shihu_mode_numeric(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    numeric_fast::mode_numeric_fast(arr)
}

#[pg_extern(name = "shihu_mode", immutable, parallel_safe)]
fn shihu_mode_text(arr: Array<String>) -> Option<String> {
    let mut vals: Vec<String> = arr.iter().flatten().collect();
    vals.sort();
    mode_sorted_ord(&vals)
}

// =========================================================================
// 5. Single-pass + single-sort Summary Table
// =========================================================================

fn summary_iter(mut vals: Vec<f64>, nulls: i64) -> TableIterator<'static, (
    name!(count, i64),
    name!(null_count, i64),
    name!(sum, Option<f64>),
    name!(mean, Option<f64>),
    name!(stddev_samp, Option<f64>),
    name!(min, Option<f64>),
    name!(q1, Option<f64>),
    name!(median, Option<f64>),
    name!(q3, Option<f64>),
    name!(max, Option<f64>),
)> {
    let s = compute_summary(&mut vals, nulls);
    TableIterator::once((
        s.count,
        s.null_count,
        s.sum,
        s.mean,
        s.stddev_samp,
        s.min,
        s.q1,
        s.median,
        s.q3,
        s.max,
    ))
}

#[pg_extern(name = "shihu_summary", immutable, parallel_safe)]
fn shihu_summary_f64(arr: Array<f64>) -> TableIterator<'static, (
    name!(count, i64),
    name!(null_count, i64),
    name!(sum, Option<f64>),
    name!(mean, Option<f64>),
    name!(stddev_samp, Option<f64>),
    name!(min, Option<f64>),
    name!(q1, Option<f64>),
    name!(median, Option<f64>),
    name!(q3, Option<f64>),
    name!(max, Option<f64>),
)> {
    let (vals, nulls) = extract_f64(arr);
    summary_iter(vals, nulls)
}

#[pg_extern(name = "shihu_summary", immutable, parallel_safe)]
fn shihu_summary_i64(arr: Array<i64>) -> TableIterator<'static, (
    name!(count, i64),
    name!(null_count, i64),
    name!(sum, Option<f64>),
    name!(mean, Option<f64>),
    name!(stddev_samp, Option<f64>),
    name!(min, Option<f64>),
    name!(q1, Option<f64>),
    name!(median, Option<f64>),
    name!(q3, Option<f64>),
    name!(max, Option<f64>),
)> {
    let (raw, nulls) = extract_i64(arr);
    let vals: Vec<f64> = raw.into_iter().map(|v| v as f64).collect();
    summary_iter(vals, nulls)
}

#[pg_extern(name = "shihu_summary", immutable, parallel_safe)]
fn shihu_summary_i32(arr: Array<i32>) -> TableIterator<'static, (
    name!(count, i64),
    name!(null_count, i64),
    name!(sum, Option<f64>),
    name!(mean, Option<f64>),
    name!(stddev_samp, Option<f64>),
    name!(min, Option<f64>),
    name!(q1, Option<f64>),
    name!(median, Option<f64>),
    name!(q3, Option<f64>),
    name!(max, Option<f64>),
)> {
    let (raw, nulls) = extract_i32(arr);
    let vals: Vec<f64> = raw.into_iter().map(|v| v as f64).collect();
    summary_iter(vals, nulls)
}

#[pg_extern(name = "shihu_summary", immutable, parallel_safe)]
fn shihu_summary_numeric(arr: Array<AnyNumeric>) -> TableIterator<'static, (
    name!(count, i64),
    name!(null_count, i64),
    name!(sum, Option<f64>),
    name!(mean, Option<f64>),
    name!(stddev_samp, Option<f64>),
    name!(min, Option<f64>),
    name!(q1, Option<f64>),
    name!(median, Option<f64>),
    name!(q3, Option<f64>),
    name!(max, Option<f64>),
)> {
    let (vals, nulls) = extract_numeric_as_f64(arr);
    summary_iter(vals, nulls)
}
