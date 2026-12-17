# `shihu` v0.1.0 Benchmark Report

## Test Environment
- **OS / Arch**: Rocky Linux 10.3 (`x86_64`)
- **Database**: PostgreSQL 19.0
- **Toolchain**: Rust `1.100.1`, `pgrx 0.19.5` (release profile, `opt-level = 3`, `lto = "thin"`)
- **Methodology**: Warm cache (`shared_buffers`), 5 runs median `Execution Time` from `EXPLAIN (ANALYZE, BUFFERS)`. Every row contains a distinct randomly generated array (100% unique arrays, zero repeated-array bias).
- **Datasets**:
  - `S1`: 100,000 rows × 3–20 elements (~1.15M total elements; `float8[]` and `numeric[]`), plus a normalized 1.15M-row detail table (`S1_detail`) for Q5 rollup reference.
  - `S2`: 20,000 rows × 100 elements (2.0M total elements; `float8[]`).
  - `S3`: 2,000 rows × 1,000 elements (2.0M total elements; `float8[]`).

## Single-Core (`max_parallel_workers_per_gather = 0`)
| Case | `shihu` (ms) | `LATERAL unnest()` (ms) | Speedup | Temp Blocks (`shihu` / `unnest`) |
|---|---:|---:|---:|---:|
| S1 `float8[]` (100k × ~11.5) / Q1 Basic (`sum`+`mean`+`stddev_samp`) | 49.90 | 211.87 | **4.25x** | 0 / 0 |
| S1 `float8[]` (100k × ~11.5) / Q2 Percentiles (`p25`/`50`/`75`/`95`) | 65.08 | 284.38 | **4.37x** | 0 / 0 |
| S1 `float8[]` (100k × ~11.5) / Q3 10-metric Summary | 175.41 | 323.20 | **1.84x** | 0 / 0 |
| S1 `float8[]` (100k × ~11.5) / Q4 Weighted Mean + Mode | 61.24 | 370.45 | **6.05x** | 0 / 0 |
| S1 `numeric[]` (100k × ~11.5) / Q1 Basic (`sum`+`mean`+`stddev_samp`) | 106.81 | 337.36 | **3.16x** | 0 / 0 |
| S1 `numeric[]` (100k × ~11.5) / Q2 Percentiles (`p25`/`50`/`75`/`95`) | 75.06 | 376.02 | **5.01x** | 0 / 0 |
| S1 `numeric[]` (100k × ~11.5) / Q3 10-metric Summary | 187.05 | 597.88 | **3.20x** | 0 / 0 |
| S1 `numeric[]` (100k × ~11.5) / Q4 Weighted Mean + Mode | 273.64 | 510.76 | **1.87x** | 0 / 0 |
| S2 `float8[]` (20k × 100) / Q1 Basic (`sum`+`mean`+`stddev_samp`) | 34.58 | 241.49 | **6.98x** | 0 / 0 |
| S2 `float8[]` (20k × 100) / Q2 Percentiles (`p25`/`50`/`75`/`95`) | 37.95 | 328.40 | **8.65x** | 0 / 0 |
| S2 `float8[]` (20k × 100) / Q3 10-metric Summary | 72.58 | 377.91 | **5.21x** | 0 / 0 |
| S2 `float8[]` (20k × 100) / Q4 Weighted Mean + Mode | 51.70 | 452.46 | **8.75x** | 0 / 0 |
| S3 `float8[]` (2k × 1000) / Q1 Basic (`sum`+`mean`+`stddev_samp`) | 49.30 | 234.68 | **4.76x** | 0 / 0 |
| S3 `float8[]` (2k × 1000) / Q2 Percentiles (`p25`/`50`/`75`/`95`) | 38.94 | 345.04 | **8.86x** | 0 / 0 |
| S3 `float8[]` (2k × 1000) / Q3 10-metric Summary | 50.65 | 396.59 | **7.83x** | 0 / 0 |
| S3 `float8[]` (2k × 1000) / Q4 Weighted Mean + Mode | 69.94 | 479.88 | **6.86x** | 0 / 0 |
| S1 `float8[]` / Q5 H1 Rollup (`shihu_concat_agg` + `shihu_median`) | 70.20 | 497.34 | **7.08x** | 1,590 / 7,321 |
| S1 `numeric[]` / Q5 H1 Rollup (`shihu_concat_agg` + `shihu_median`) | 80.74 | 587.33 | **7.27x** | 2,141 / 5,919 |
| S1_detail (1.15M normalized rows) / Q5 Reference | — | 192.91 | — | — / 0 |

## Default Parallel Observation
| Case | `shihu` (ms, workers) | `LATERAL unnest()` (ms, workers) | Speedup |
|---|---:|---:|---:|
| S1 `float8[]` / Q2 Percentiles | 61.39 (`w=0`) | 281.38 (`w=0`) | **4.58x** |
| S1 `float8[]` / Q3 10-metric Summary | 66.37 (`w=2`) | 316.83 (`w=0`) | **4.77x** |
| S2 `float8[]` / Q3 10-metric Summary | 30.09 (`w=2`) | 373.96 (`w=0`) | **12.43x** |
| S3 `float8[]` / Q3 10-metric Summary | 50.91 (`w=0`) | 393.34 (`w=0`) | **7.73x** |
| S1 `float8[]` / Q5 H1 Rollup | 70.56 (`w=0`) | 326.32 (`w=2`) | **4.62x** |
| S1_detail (1.15M normalized rows) / Q5 Reference | — | 191.85 (`w=0`) | — |
