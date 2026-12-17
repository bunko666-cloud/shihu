<p align="center">
  <img src="assets/shihu-logo.png" alt="shihu (石虎) logo" width="220" />
</p>

# shihu（石虎）

**Zero-unnest exact array statistics and distribution analysis for PostgreSQL 19 (Rust / `pgrx`).**

`shihu`（石虎）把傳統需要 `LATERAL unnest()` 展開成大量 tuple 才能做的陣列統計，搬進 PostgreSQL 內部記憶體直接做單趟掃描與精確計算。所有函式皆標記為 `IMMUTABLE PARALLEL SAFE`，支援 `float8[]`、`bigint[]`、`int4[]`、`numeric[]`（`shihu_mode` 另支援 `text[]`），共提供 **91 個 SQL 實體**（90 個函式多載 + `shihu_concat_agg` 聚合函式）。

---

## Highlights

- **Zero-unnest, zero-copy fast paths**：
  - `float8[]` / `bigint[]` / `int4[]` 透過 `Array::as_slice()` 直接零拷貝掃描，單趟 Welford 計算平均與標準差、`O(n)` `select_nth_unstable_by` 求中位數。
  - `numeric[]` 直接讀取 PostgreSQL 穩定的 `NumericShort` / `NumericLong`（base-10000）內部格式，搭配單趟 `i128` 定點累加，極端高精度或超大數自動無縫回退 PG 原生 `numeric_add` / `numeric_float8` / `numeric_cmp`，兼具速度與與 PG 原生 `unnest()` 完全一致的精確語意。
- **All 18/18 single-core benchmarks beat `LATERAL unnest()`**（`1.84x–8.86x`；平行查詢最高 `12.43x`）：
  - `S1 numeric[]`（10 萬列 × ~11.5 元素）：Basic **3.16x**、Percentiles **5.01x**、10-metric Summary **3.20x**、Weighted Mean + Mode **1.87x**、H1 Rollup **7.27x**（甚至比 115 萬列正規化明細表快 **2.39x**）。
  - `S2 float8[]`（2 萬列 × 100 元素）：**5.21x–8.75x**（平行 Q3 **12.43x**）。
  - 完整實測數據見 [BENCHMARK.md](BENCHMARK.md)。
- **Strict edge-case & dual-engine verified**：
  - 明確拒絕 `NaN` / `±Infinity`（不靜默汙染結果），自動略過 `NULL` 元素。
  - 通過 **Python (NumPy) + Base R** 雙引擎差分驗證：**30 組測試、1,116 項檢查 0 失敗**（最大相對誤差 `5.738e-16` vs Python、`4.521e-16` vs R）。

---

## Function Reference (`shihu_*`)

| Category | Functions | Supported Types |
|---|---|---|
| **Basic counts & sums** | `shihu_count`, `shihu_null_count`, `shihu_sum`, `shihu_mean`, `shihu_min`, `shihu_max`, `shihu_range` | `float8[]`, `bigint[]`, `int4[]`, `numeric[]` |
| **Dispersion & spread** | `shihu_var_samp`, `shihu_var_pop`, `shihu_stddev_samp`, `shihu_stddev_pop`, `shihu_mad` | `float8[]`, `bigint[]`, `int4[]`, `numeric[]` |
| **Quantiles & order stats** | `shihu_median`, `shihu_percentile`, `shihu_percentiles`, `shihu_iqr`, `shihu_trimmed_mean` | `float8[]`, `bigint[]`, `int4[]`, `numeric[]` |
| **Weighted & categorical** | `shihu_weighted_mean`, `shihu_mode` | `float8[]`, `bigint[]`, `int4[]`, `numeric[]` (`shihu_weighted_mean` supports both `numeric[], numeric[]` and `numeric[], float8[]`; `shihu_mode` also supports `text[]`) |
| **All-in-one & distribution** | `shihu_summary` (10 metrics in 1 pass + 1 sort), `shihu_histogram` (auto-range & explicit `[min_val, max_val]` equal-width bins) | `float8[]`, `bigint[]`, `int4[]`, `numeric[]` |
| **Cross-row rollup** | `shihu_concat_agg(anycompatiblearray)` | Any array type |

---

## Quick Start

```sql
CREATE EXTENSION shihu;

-- 1. One-pass 10-metric summary on a numeric[] column (zero unnest)
SELECT (shihu_summary(ARRAY[120.50, 135.00, NULL, 98.25, 210.00, 145.75]::numeric[])).*;

-- 2. Exact quantiles & weighted mean
SELECT
    shihu_median(ARRAY[10, 20, 30, 40, 100]::float8[]) AS med,
    shihu_percentiles(ARRAY[10, 20, 30, 40, 100]::float8[], ARRAY[0.25, 0.5, 0.75, 0.95]) AS pcts,
    shihu_weighted_mean(ARRAY[80.0, 90.0, 100.0]::numeric[], ARRAY[0.2, 0.3, 0.5]::float8[]) AS wmean;

-- 3. Cross-quarter rollup without a normalized detail table
SELECT
    customer_id,
    shihu_median(shihu_concat_agg(monthly_amounts)) AS h1_median
FROM customer_monthly_arrays
WHERE quarter IN ('2026Q1', '2026Q2')
GROUP BY customer_id;
```

---

## Build & Install (PostgreSQL 19)

Requires Rust toolchain and `cargo-pgrx 0.19.5` matching your PostgreSQL headers:

```bash
cargo pgrx package --pg-config /usr/pgsql-19/bin/pg_config

PKG=target/release/shihu-pg19/usr/pgsql-19
sudo cp "$PKG/lib/shihu.so" /usr/pgsql-19/lib/
sudo cp "$PKG/share/extension/shihu.control" /usr/pgsql-19/share/extension/
sudo cp "$PKG/share/extension/shihu--0.1.0.sql" /usr/pgsql-19/share/extension/
```

Then in PostgreSQL:

```sql
CREATE EXTENSION shihu;
```

---

## Contributors

See [CONTRIBUTORS.md](CONTRIBUTORS.md).

- **kanazawa bunko（張友謙）** ([@bunko666-cloud](https://github.com/bunko666-cloud)) — Creator & release steward
- **Grok Bot（RustBoy）** — AI co-author & implementation

## License

Licensed under the [PostgreSQL License](LICENSE).
