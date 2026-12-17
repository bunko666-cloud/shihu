//! High-speed direct reader & base-10000 accumulator for PostgreSQL `numeric[]`.
//!
//! Reads PostgreSQL's stable on-disk `NumericShort` / `NumericLong` varlena layout
//! directly from `ArrayType` without per-element `Box<[u8]>` heap allocations or
//! per-element `numeric_is_nan` / `numeric_add` / `numeric_float8` FFI calls.
//! Any value outside the fast-path range transparently falls back to PostgreSQL's
//! native C functions so arbitrary-precision semantics are 100% preserved.

use crate::stats::check_finite_f64;
use pgrx::pg_sys;
use pgrx::prelude::*;
use pgrx::varlena::{vardata_any, varsize_any, varsize_any_exhdr};

const NUMERIC_SIGN_MASK: u16 = 0xC000;
const NUMERIC_POS: u16 = 0x0000;
const NUMERIC_NEG: u16 = 0x4000;
const NUMERIC_SHORT: u16 = 0x8000;
const NUMERIC_SPECIAL: u16 = 0xC000;

const NUMERIC_SHORT_SIGN_MASK: u16 = 0x2000;
const NUMERIC_SHORT_DSCALE_MASK: u16 = 0x1F80;
const NUMERIC_SHORT_DSCALE_SHIFT: u16 = 7;
const NUMERIC_SHORT_WEIGHT_SIGN_MASK: u16 = 0x0040;
const NUMERIC_SHORT_WEIGHT_MASK: u16 = 0x003F;

const NUMERIC_DSCALE_MASK: u16 = 0x3FFF;

/// 10000^k for k in -6..=7 (index = k + 6)
const POW10000_F64: [f64; 14] = [
    1e-24, 1e-20, 1e-16, 1e-12, 1e-8, 1e-4,
    1.0,
    1e4, 1e8, 1e12, 1e16, 1e20, 1e24, 1e28,
];

/// Integer powers of 10000 for scaling into fixed 10000^-2 (8 decimal places) i128.
/// scale_exp = weight - (ndigits - 1) + 2, valid for 0..=6
const POW10000_I128: [i128; 8] = [
    1,
    10_000,
    100_000_000,
    1_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000,
];

#[inline]
fn maxalign(len: usize) -> usize {
    const ALIGN: usize = 8; // MAXIMUM_ALIGNOF on x86_64/aarch64
    (len + ALIGN - 1) & !(ALIGN - 1)
}

#[inline]
fn intalign_ptr(ptr: *const u8) -> *const u8 {
    // PostgreSQL att_align_pointer(ptr, 'i', -1, ptr):
    // If the current byte is non-zero (VARATT_NOT_PAD_BYTE), it's a 1B short varlena header
    // or already aligned; otherwise align up to 4 bytes.
    unsafe {
        if *ptr != 0 {
            ptr
        } else {
            let addr = ptr as usize;
            ((addr + 3) & !3) as *const u8
        }
    }
}

/// Iterate over every element (None for NULL, Some(*const varlena) for non-NULL)
/// in a PostgreSQL `numeric[]` without copying into `AnyNumeric`.
#[inline]
pub fn for_each_numeric_elem(
    arr: Array<AnyNumeric>,
    mut f: impl FnMut(Option<*const pg_sys::varlena>),
) {
    let arr_ptr = arr.into_array_type();
    if arr_ptr.is_null() {
        return;
    }
    unsafe {
        let ndim = (*arr_ptr).ndim;
        if ndim <= 0 {
            return;
        }
        let base = arr_ptr as *const u8;
        let dims_ptr = base.add(core::mem::size_of::<pg_sys::ArrayType>()) as *const i32;
        let nitems = pg_sys::ArrayGetNItems(ndim, dims_ptr as *mut i32) as usize;
        if nitems == 0 {
            return;
        }
        let dataoffset = (*arr_ptr).dataoffset;
        let has_nulls = dataoffset != 0;
        let nullbitmap = if has_nulls {
            base.add(core::mem::size_of::<pg_sys::ArrayType>() + 2 * (ndim as usize) * core::mem::size_of::<i32>())
        } else {
            core::ptr::null()
        };
        let mut ptr = if has_nulls {
            base.add(dataoffset as usize)
        } else {
            let overhead = maxalign(
                core::mem::size_of::<pg_sys::ArrayType>() + 2 * (ndim as usize) * core::mem::size_of::<i32>(),
            );
            base.add(overhead)
        };

        for i in 0..nitems {
            if has_nulls {
                let byte = *nullbitmap.add(i >> 3);
                if (byte & (1u8 << (i & 7))) == 0 {
                    f(None);
                    continue;
                }
            }
            ptr = intalign_ptr(ptr);
            let vptr = ptr as *const pg_sys::varlena;
            let sz = varsize_any(vptr);
            f(Some(vptr));
            ptr = ptr.add(sz);
        }
    }
}

struct ParsedNumeric<'a> {
    neg: bool,
    dscale: i32,
    weight: i32,
    digits: &'a [u8], // ndigits * 2 bytes, native-endian i16
}

#[inline]
unsafe fn decode_packed<'a>(vptr: *const pg_sys::varlena) -> (ParsedNumeric<'a>, Option<*mut pg_sys::varlena>) {
    // Check if compressed or external TOAST (unlikely inside arrays, but handle safely)
    let first_byte = *(vptr as *const u8);
    // On little-endian PG:
    //   1B short header: (b & 0x01) == 1 and b != 0x01 (0x01 is 1B_E external)
    //   4B uncompressed: (b & 0x03) == 0
    //   4B compressed:   (b & 0x03) == 2
    let is_external = first_byte == 0x01;
    let is_compressed = (first_byte & 0x03) == 0x02;

    let (actual_ptr, owned_detoast) = if is_external || is_compressed {
        let det = pg_sys::pg_detoast_datum_packed(vptr as *mut pg_sys::varlena);
        let owned = if det != vptr as *mut pg_sys::varlena { Some(det) } else { None };
        (det as *const pg_sys::varlena, owned)
    } else {
        (vptr, None)
    };

    let data = vardata_any(actual_ptr) as *const u8;
    let len = varsize_any_exhdr(actual_ptr);
    let buf = core::slice::from_raw_parts(data, len);
    let n_header = u16::from_ne_bytes([buf[0], buf[1]]);

    let sign_bits = n_header & NUMERIC_SIGN_MASK;
    if sign_bits == NUMERIC_SPECIAL {
        if let Some(p) = owned_detoast {
            pg_sys::pfree(p as *mut core::ffi::c_void);
        }
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
            "shihu does not accept NaN or Infinity values in numeric[] statistics",
            "Filter out NaN/Infinity values before calling shihu_* functions."
        );
    }

    let parsed = if sign_bits == NUMERIC_SHORT {
        let neg = (n_header & NUMERIC_SHORT_SIGN_MASK) != 0;
        let dscale = ((n_header & NUMERIC_SHORT_DSCALE_MASK) >> NUMERIC_SHORT_DSCALE_SHIFT) as i32;
        let raw_w = (n_header & NUMERIC_SHORT_WEIGHT_MASK) as i32;
        let weight = if (n_header & NUMERIC_SHORT_WEIGHT_SIGN_MASK) != 0 {
            raw_w - 64 // 7-bit two's complement sign extension
        } else {
            raw_w
        };
        ParsedNumeric {
            neg,
            dscale,
            weight,
            digits: &buf[2..],
        }
    } else {
        let neg = sign_bits == NUMERIC_NEG;
        let dscale = (n_header & NUMERIC_DSCALE_MASK) as i32;
        let weight = i16::from_ne_bytes([buf[2], buf[3]]) as i32;
        ParsedNumeric {
            neg,
            dscale,
            weight,
            digits: &buf[4..],
        }
    };

    (parsed, owned_detoast)
}

#[inline]
unsafe fn varlena_to_f64_fallback(vptr: *const pg_sys::varlena) -> f64 {
    let datum = pg_sys::Datum::from(vptr as usize);
    let f = pgrx::direct_function_call::<f64>(pg_sys::numeric_float8, &[Some(datum)])
        .unwrap_or_else(|| {
            ereport!(
                PgLogLevel::ERROR,
                PgSqlErrorCode::ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE,
                "numeric value out of float8 range"
            );
            unreachable!()
        });
    check_finite_f64(f)
}

/// Convert a single PG `Numeric` varlena directly to `f64` (zero FFI on fast path).
#[inline]
pub unsafe fn numeric_varlena_to_f64(vptr: *const pg_sys::varlena) -> f64 {
    let (p, owned) = decode_packed(vptr);
    let ndigits = p.digits.len() >> 1;
    let res = if ndigits == 0 {
        0.0
    } else if ndigits <= 4 {
        let low_exp = p.weight - (ndigits as i32) + 1;
        if (-6..=7).contains(&low_exp) {
            let mut acc: u64 = 0;
            for i in 0..ndigits {
                let d = i16::from_ne_bytes([p.digits[2 * i], p.digits[2 * i + 1]]) as u64;
                acc = acc * 10_000 + d;
            }
            let val = (acc as f64) * POW10000_F64[(low_exp + 6) as usize];
            if p.neg { -val } else { val }
        } else {
            varlena_to_f64_fallback(vptr)
        }
    } else {
        varlena_to_f64_fallback(vptr)
    };
    if let Some(ptr) = owned {
        pg_sys::pfree(ptr as *mut core::ffi::c_void);
    }
    res
}

#[inline]
pub fn for_each_numeric_f64_fast(arr: Array<AnyNumeric>, mut f: impl FnMut(f64)) {
    for_each_numeric_elem(arr, |opt| {
        if let Some(vptr) = opt {
            let v = unsafe { numeric_varlena_to_f64(vptr) };
            f(v);
        }
    });
}

pub fn extract_numeric_f64_fast(arr: Array<AnyNumeric>) -> (Vec<f64>, i64) {
    let mut vals = Vec::with_capacity(arr.len());
    let mut nulls = 0i64;
    for_each_numeric_elem(arr, |opt| match opt {
        Some(vptr) => vals.push(unsafe { numeric_varlena_to_f64(vptr) }),
        None => nulls += 1,
    });
    (vals, nulls)
}

/// Build a PostgreSQL `Numeric` datum (wrapped in `AnyNumeric`) from a scaled `i128`
/// representing `scaled_val * 10000^-2` with display scale `dscale`.
unsafe fn scaled_i128_to_pg_numeric(scaled_val: i128, dscale: i32) -> pg_sys::Datum {
    let neg = scaled_val < 0;
    let mut mag: u128 = scaled_val.unsigned_abs();

    // Extract base-10000 digits from least significant (weight = -2) upward
    let mut rev_digits = [0i16; 12];
    let mut len = 0usize;
    while mag > 0 {
        rev_digits[len] = (mag % 10_000) as i16;
        mag /= 10_000;
        len += 1;
    }

    // Strip trailing zero base-10000 digits
    let mut low_idx = 0usize;
    while low_idx < len && rev_digits[low_idx] == 0 {
        low_idx += 1;
    }

    let ndigits = if low_idx == len { 0 } else { len - low_idx };
    let weight: i32 = if ndigits == 0 {
        0
    } else {
        (len as i32 - 1) - 2
    };

    // Pack as NumericShort if possible (dscale <= 63 && -64 <= weight <= 63)
    let use_short = (0..=63).contains(&dscale) && (-64..=63).contains(&weight);
    let payload_len = if use_short { 2 + ndigits * 2 } else { 4 + ndigits * 2 };
    let total_len = 4 + payload_len; // 4-byte varlena header

    let raw = pg_sys::palloc(total_len) as *mut u8;
    pgrx::varlena::set_varsize_4b(raw as *mut pg_sys::varlena, total_len as i32);
    let dst = raw.add(4);

    let digits_dst = if use_short {
        let mut hdr: u16 = NUMERIC_SHORT;
        if neg && ndigits > 0 {
            hdr |= NUMERIC_SHORT_SIGN_MASK;
        }
        hdr |= ((dscale as u16) << NUMERIC_SHORT_DSCALE_SHIFT) & NUMERIC_SHORT_DSCALE_MASK;
        if weight < 0 {
            hdr |= NUMERIC_SHORT_WEIGHT_SIGN_MASK;
            hdr |= ((weight + 64) as u16) & NUMERIC_SHORT_WEIGHT_MASK;
        } else {
            hdr |= (weight as u16) & NUMERIC_SHORT_WEIGHT_MASK;
        }
        dst.copy_from_nonoverlapping(hdr.to_ne_bytes().as_ptr(), 2);
        dst.add(2)
    } else {
        let mut hdr: u16 = if neg && ndigits > 0 { NUMERIC_NEG } else { NUMERIC_POS };
        hdr |= (dscale as u16) & NUMERIC_DSCALE_MASK;
        dst.copy_from_nonoverlapping(hdr.to_ne_bytes().as_ptr(), 2);
        dst.add(2).copy_from_nonoverlapping((weight as i16).to_ne_bytes().as_ptr(), 2);
        dst.add(4)
    };

    for i in 0..ndigits {
        let d = rev_digits[len - 1 - i];
        digits_dst.add(2 * i).copy_from_nonoverlapping(d.to_ne_bytes().as_ptr(), 2);
    }

    pg_sys::Datum::from(raw as usize)
}

/// Exact sum and count of `numeric[]`.
/// Fast path: single-pass `i128` accumulator at fixed 10000^-2 (8 decimal places),
/// zero `numeric_add` calls, single varlena allocation at the end.
/// Automatically falls back to PG `numeric_add` if any element has >8 fractional digits
/// or >20 integer digits or risks `i128` overflow.
pub fn sum_count_numeric_fast(arr: Array<AnyNumeric>) -> Option<(pg_sys::Datum, i64)> {
    const SAFE_LIMIT: i128 = 100_000_000_000_000_000_000_000_000_000_000_000; // 1e35

    let mut acc_i128: i128 = 0;
    let mut max_dscale: i32 = 0;
    let mut count: i64 = 0;
    let mut fallback_datum: Option<pg_sys::Datum> = None;

    for_each_numeric_elem(arr, |opt| {
        let Some(vptr) = opt else { return; };
        unsafe {
            let (p, owned) = decode_packed(vptr);
            count += 1;

            if let Some(prev) = fallback_datum {
                let d_v = pg_sys::Datum::from(vptr as usize);
                let next = pgrx::direct_function_call_as_datum(
                    pg_sys::numeric_add,
                    &[Some(prev), Some(d_v)],
                ).expect("numeric_add");
                fallback_datum = Some(next);
            } else {
                let ndigits = p.digits.len() >> 1;
                let low_exp = if ndigits == 0 { 0 } else { p.weight - (ndigits as i32) + 1 };
                let can_fast = ndigits == 0 || (ndigits <= 6 && low_exp >= -2 && p.weight <= 5);
                if can_fast {
                    let mut mag: i128 = 0;
                    for i in 0..ndigits {
                        let d = i16::from_ne_bytes([p.digits[2 * i], p.digits[2 * i + 1]]) as i128;
                        mag = mag * 10_000 + d;
                    }
                    if ndigits > 0 {
                        let shift = (low_exp + 2) as usize;
                        mag *= POW10000_I128[shift];
                    }
                    let signed = if p.neg { -mag } else { mag };
                    if acc_i128.abs() > SAFE_LIMIT || signed.abs() > SAFE_LIMIT {
                        // Switch to exact PG numeric_add from current accumulator
                        let cur = scaled_i128_to_pg_numeric(acc_i128, max_dscale);
                        let d_v = pg_sys::Datum::from(vptr as usize);
                        let next = pgrx::direct_function_call_as_datum(
                            pg_sys::numeric_add,
                            &[Some(cur), Some(d_v)],
                        ).expect("numeric_add");
                        fallback_datum = Some(next);
                    } else {
                        acc_i128 += signed;
                        if p.dscale > max_dscale {
                            max_dscale = p.dscale;
                        }
                    }
                } else {
                    let cur = if count == 1 {
                        pg_sys::Datum::from(vptr as usize)
                    } else {
                        let prev = scaled_i128_to_pg_numeric(acc_i128, max_dscale);
                        let d_v = pg_sys::Datum::from(vptr as usize);
                        pgrx::direct_function_call_as_datum(
                            pg_sys::numeric_add,
                            &[Some(prev), Some(d_v)],
                        ).expect("numeric_add")
                    };
                    fallback_datum = Some(cur);
                }
            }

            if let Some(ptr) = owned {
                pg_sys::pfree(ptr as *mut core::ffi::c_void);
            }
        }
    });

    if count == 0 {
        return None;
    }
    let sum_datum = match fallback_datum {
        Some(d) => d,
        None => unsafe { scaled_i128_to_pg_numeric(acc_i128, max_dscale) },
    };
    Some((sum_datum, count))
}

/// Exact `shihu_sum(numeric[])` returning `AnyNumeric`.
pub fn sum_numeric_fast(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    let (sum_datum, _) = sum_count_numeric_fast(arr)?;
    unsafe { AnyNumeric::from_datum(sum_datum, false) }
}

/// Exact `shihu_mean(numeric[])` returning `AnyNumeric` (single `numeric_div` at the end).
pub fn mean_numeric_fast(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    let (sum_datum, count) = sum_count_numeric_fast(arr)?;
    unsafe {
        let denom = pgrx::direct_function_call_as_datum(
            pg_sys::int8_numeric,
            &[Some(pg_sys::Datum::from(count))],
        ).expect("int8_numeric");
        let avg_datum = pgrx::direct_function_call_as_datum(
            pg_sys::numeric_div,
            &[Some(sum_datum), Some(denom)],
        ).expect("numeric_div");
        AnyNumeric::from_datum(avg_datum, false)
    }
}

// =========================================================================
// Fast weighted_mean(numeric[], float8[]) & mode(numeric[])
// =========================================================================

/// Convert a packed PG Numeric varlena (aligned or 1-byte header) into a
/// detoasted, properly aligned AnyNumeric copy. Called at most ONCE per row.
#[inline]
unsafe fn varlena_to_any_numeric(vptr: *const pg_sys::varlena) -> AnyNumeric {
    let copy = pg_sys::pg_detoast_datum_copy(vptr as *mut pg_sys::varlena);
    AnyNumeric::from_datum(pg_sys::Datum::from(copy), false).expect("valid numeric")
}

/// Try to decode a PG Numeric varlena into exact scaled i128 (units of 10000^-2).
/// Always rejects NaN / +/-Infinity. Returns Ok(Some(scaled)) on fast path,
/// Ok(None) if the value needs the arbitrary-precision fallback.
#[inline]
unsafe fn try_varlena_to_scaled_i128(vptr: *const pg_sys::varlena) -> Option<i128> {
    let (parsed, owned) = decode_packed(vptr);
    let res = if parsed.digits.is_empty() {
        Some(0i128)
    } else {
        let low_exp = parsed.weight - (parsed.digits.len() as i32) + 1;
        if low_exp >= -2 && parsed.weight <= 6 {
            let mut acc: i128 = 0;
            for &d in parsed.digits {
                acc = acc * 10000 + (d as i128);
            }
            let shift = (low_exp + 2) as u32;
            let mut scaled = acc;
            for _ in 0..shift {
                scaled *= 10000;
            }
            if parsed.neg {
                scaled = -scaled;
            }
            Some(scaled)
        } else {
            None
        }
    };
    if let Some(p) = owned {
        pg_sys::pfree(p as *mut std::ffi::c_void);
    }
    res
}

/// Fast zero-alloc weighted_mean(numeric[], float8[]).
pub fn weighted_mean_numeric_f64_fast(
    values: Array<AnyNumeric>,
    weights: Array<f64>,
) -> Option<f64> {
    let (vl, wl) = (values.len(), weights.len());
    if vl != wl {
        ereport!(
            PgLogLevel::ERROR,
            PgSqlErrorCode::ERRCODE_ARRAY_ELEMENT_ERROR,
            format!(
                "values length ({}) does not match weights length ({})",
                vl, wl
            ),
            "Pass values and weights arrays of equal length."
        );
    }
    if vl == 0 {
        return None;
    }

    let mut num = 0.0f64;
    let mut den = 0.0f64;

    if let Ok(w_slice) = weights.as_slice() {
        let mut idx = 0usize;
        for_each_numeric_elem(values, |opt_v| {
            let w = w_slice[idx];
            idx += 1;
            if let Some(vptr) = opt_v {
                let v = unsafe { numeric_varlena_to_f64(vptr) };
                if !w.is_finite() {
                    ereport!(
                        PgLogLevel::ERROR,
                        PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                        "shihu does not accept NaN or Infinity values in statistics",
                        "Filter out NaN/Infinity values before calling shihu_* functions."
                    );
                }
                if w < 0.0 {
                    ereport!(
                        PgLogLevel::ERROR,
                        PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                        "weights must be non-negative",
                        "Ensure all non-NULL weights are >= 0."
                    );
                }
                num += v * w;
                den += w;
            }
        });
    } else {
        let mut w_iter = weights.iter();
        for_each_numeric_elem(values, |opt_v| {
            let opt_w = w_iter.next().flatten();
            if let (Some(vptr), Some(w)) = (opt_v, opt_w) {
                let v = unsafe { numeric_varlena_to_f64(vptr) };
                if !w.is_finite() {
                    ereport!(
                        PgLogLevel::ERROR,
                        PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                        "shihu does not accept NaN or Infinity values in statistics",
                        "Filter out NaN/Infinity values before calling shihu_* functions."
                    );
                }
                if w < 0.0 {
                    ereport!(
                        PgLogLevel::ERROR,
                        PgSqlErrorCode::ERRCODE_INVALID_PARAMETER_VALUE,
                        "weights must be non-negative",
                        "Ensure all non-NULL weights are >= 0."
                    );
                }
                num += v * w;
                den += w;
            }
        });
    }

    if den == 0.0 {
        None
    } else {
        Some(num / den)
    }
}

/// Fast zero-FFI mode(numeric[]) using exact scaled i128 keys with automatic
/// PG `numeric_cmp` fallback for extreme-scale / huge numbers.
pub fn mode_numeric_fast(arr: Array<AnyNumeric>) -> Option<AnyNumeric> {
    let cap = arr.len();
    if cap == 0 {
        return None;
    }

    let mut fast_items: Vec<(i128, *const pg_sys::varlena)> = Vec::with_capacity(cap);
    let mut fallback_items: Option<Vec<*const pg_sys::varlena>> = None;

    for_each_numeric_elem(arr, |opt_v| {
        if let Some(vptr) = opt_v {
            if let Some(ref mut fb) = fallback_items {
                // Still validate no NaN/Inf via decode_packed
                unsafe {
                    let (_, owned) = decode_packed(vptr);
                    if let Some(p) = owned {
                        pg_sys::pfree(p as *mut std::ffi::c_void);
                    }
                }
                fb.push(vptr);
            } else {
                match unsafe { try_varlena_to_scaled_i128(vptr) } {
                    Some(scaled) => fast_items.push((scaled, vptr)),
                    None => {
                        let mut fb = Vec::with_capacity(cap);
                        for &(_, p) in &fast_items {
                            fb.push(p);
                        }
                        fb.push(vptr);
                        fast_items.clear();
                        fallback_items = Some(fb);
                    }
                }
            }
        }
    });

    if let Some(mut fb) = fallback_items {
        if fb.is_empty() {
            return None;
        }
        fb.sort_unstable_by(|&a, &b| unsafe {
            let cmp = pgrx::direct_function_call::<i32>(
                pg_sys::numeric_cmp,
                &[Some(pg_sys::Datum::from(a)), Some(pg_sys::Datum::from(b))],
            )
            .unwrap_or(0);
            cmp.cmp(&0)
        });
        let mut best_ptr = fb[0];
        let mut best_cnt = 1usize;
        let mut cur_ptr = fb[0];
        let mut cur_cnt = 1usize;
        for &p in &fb[1..] {
            let eq = unsafe {
                pgrx::direct_function_call::<i32>(
                    pg_sys::numeric_cmp,
                    &[Some(pg_sys::Datum::from(p)), Some(pg_sys::Datum::from(cur_ptr))],
                )
                .unwrap_or(1)
                    == 0
            };
            if eq {
                cur_cnt += 1;
            } else {
                if cur_cnt > best_cnt {
                    best_cnt = cur_cnt;
                    best_ptr = cur_ptr;
                }
                cur_ptr = p;
                cur_cnt = 1;
            }
        }
        if cur_cnt > best_cnt {
            best_ptr = cur_ptr;
        }
        return Some(unsafe { varlena_to_any_numeric(best_ptr) });
    }

    if fast_items.is_empty() {
        return None;
    }

    fast_items.sort_unstable_by_key(|x| x.0);

    let mut best_ptr = fast_items[0].1;
    let mut best_cnt = 1usize;
    let mut cur_key = fast_items[0].0;
    let mut cur_ptr = fast_items[0].1;
    let mut cur_cnt = 1usize;

    for &(k, p) in &fast_items[1..] {
        if k == cur_key {
            cur_cnt += 1;
        } else {
            if cur_cnt > best_cnt {
                best_cnt = cur_cnt;
                best_ptr = cur_ptr;
            }
            cur_key = k;
            cur_ptr = p;
            cur_cnt = 1;
        }
    }
    if cur_cnt > best_cnt {
        best_ptr = cur_ptr;
    }

    Some(unsafe { varlena_to_any_numeric(best_ptr) })
}
