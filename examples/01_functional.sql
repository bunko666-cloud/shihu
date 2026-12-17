\set ON_ERROR_STOP on
BEGIN;
SET LOCAL statement_timeout = '30s';
SET LOCAL temp_file_limit = '256MB';

\echo '=== 1. Core stats across float8[], bigint[], int4[], numeric[] ==='
SELECT
    shihu_count(ARRAY[10.0, NULL, 20.0, 30.0]::float8[]) AS cnt_f8,
    shihu_sum(ARRAY[10.0, NULL, 20.0, 30.0]::float8[]) AS sum_f8,
    shihu_mean(ARRAY[10.0, NULL, 20.0, 30.0]::float8[]) AS mean_f8,
    shihu_median(ARRAY[10.0, NULL, 20.0, 30.0]::float8[]) AS med_f8,
    shihu_stddev_samp(ARRAY[10.0, NULL, 20.0, 30.0]::float8[]) AS sd_s_f8,
    shihu_stddev_pop(ARRAY[10.0, NULL, 20.0, 30.0]::float8[]) AS sd_p_f8,
    shihu_iqr(ARRAY[1, 2, 3, 4, 5, 6, 7, 8]::int4[]) AS iqr_i4,
    shihu_mad(ARRAY[1, 1, 2, 2, 4, 6, 9]::bigint[]) AS mad_i8,
    shihu_trimmed_mean(ARRAY[1, 2, 3, 4, 100]::numeric[], 0.2) AS tmean_num;

\echo '=== 2. Business scenario: quarterly customer orders (numeric[]) + Q1+Q2 concat_agg ==='
CREATE TEMP TABLE customer_quarterly (
    customer_id int,
    quarter text,
    order_amounts numeric[],
    item_counts float8[],
    categories text[]
);

INSERT INTO customer_quarterly VALUES
(101, '2026Q1', ARRAY[1200.50, 850.00, 3400.00, NULL, 1200.50], ARRAY[2, 1, 5, 1, 2], ARRAY['coffee','tea','beans','coffee','coffee']),
(101, '2026Q2', ARRAY[980.00, 4500.00, 1200.50],               ARRAY[1, 6, 2],       ARRAY['tea','beans','coffee']),
(102, '2026Q1', ARRAY[500.00, 500.00, 600.00],                 ARRAY[1, 1, 2],       ARRAY['tea','tea','mug']),
(102, '2026Q2', ARRAY[NULL]::numeric[],                        ARRAY[NULL]::float8[], ARRAY[NULL]::text[]);

SELECT
    customer_id,
    quarter,
    s.count,
    round(s.sum::numeric, 2) AS sum,
    round(s.mean::numeric, 2) AS mean,
    round(s.median::numeric, 2) AS median,
    s.null_count, round(s.q3::numeric, 2) AS q3,
    shihu_weighted_mean(order_amounts, item_counts) AS wmean,
    shihu_mode(order_amounts) AS mode_amt,
    shihu_mode(categories) AS mode_cat
FROM customer_quarterly,
     LATERAL shihu_summary(order_amounts) AS s
ORDER BY customer_id, quarter;

\echo '=== 3. Half-year rollup via shihu_concat_agg (exact median without rescanning orders) ==='
WITH h1 AS (
    SELECT
        customer_id,
        shihu_concat_agg(order_amounts) AS all_amounts
    FROM customer_quarterly
    GROUP BY customer_id
)
SELECT
    customer_id,
    shihu_count(all_amounts) AS h1_orders,
    shihu_sum(all_amounts) AS h1_total,
    shihu_median(all_amounts) AS h1_exact_median,
    shihu_percentiles(all_amounts, ARRAY[0.25, 0.5, 0.75, 0.9]) AS h1_qs
FROM h1
ORDER BY customer_id;

\echo '=== 4. Histogram (auto bounds & explicit bounds) ==='
SELECT * FROM shihu_histogram(ARRAY[1, 2, 2, 3, 5, 7, 8, 9, 10]::int4[], 5);
SELECT * FROM shihu_histogram(ARRAY[0.5, 1.5, 2.5, 9.9, 10.0, 12.0]::float8[], 5, 0.0, 10.0);

\echo '=== 5. Empty & all-NULL arrays ==='
SELECT
    shihu_count(ARRAY[]::float8[]) AS empty_cnt,
    shihu_sum(ARRAY[]::float8[]) AS empty_sum,
    shihu_mean(ARRAY[NULL, NULL]::int4[]) AS allnull_mean,
    shihu_mode(ARRAY[NULL]::text[]) AS allnull_mode,
    shihu_weighted_mean(ARRAY[10.0, NULL]::float8[], ARRAY[NULL, 2.0]::float8[]) AS disjoint_wmean,
    (SELECT count(*) FROM shihu_histogram(ARRAY[]::float8[], 4)) AS empty_hist_rows;

\echo '=== 6. Error handling checks (must all raise expected errors) ==='
DO $$
DECLARE
    v_err text;
BEGIN
    BEGIN
        PERFORM shihu_mean(ARRAY[1.0, 'NaN'::float8]);
        RAISE EXCEPTION 'expected NaN error';
    EXCEPTION WHEN OTHERS THEN
        GET STACKED DIAGNOSTICS v_err = MESSAGE_TEXT;
        IF position('NaN' in v_err) = 0 THEN RAISE EXCEPTION 'unexpected: %', v_err; END IF;
    END;

    BEGIN
        PERFORM shihu_percentile(ARRAY[1.0, 2.0], 1.5);
        RAISE EXCEPTION 'expected p range error';
    EXCEPTION WHEN OTHERS THEN
        GET STACKED DIAGNOSTICS v_err = MESSAGE_TEXT;
        IF position('between 0.0 and 1.0' in v_err) = 0 THEN RAISE EXCEPTION 'unexpected: %', v_err; END IF;
    END;

    BEGIN
        PERFORM shihu_weighted_mean(ARRAY[1.0, 2.0], ARRAY[1.0]);
        RAISE EXCEPTION 'expected length mismatch error';
    EXCEPTION WHEN OTHERS THEN
        GET STACKED DIAGNOSTICS v_err = MESSAGE_TEXT;
        IF position('length' in v_err) = 0 THEN RAISE EXCEPTION 'unexpected: %', v_err; END IF;
    END;

    BEGIN
        PERFORM shihu_weighted_mean(ARRAY[1.0, 2.0], ARRAY[1.0, -0.5]);
        RAISE EXCEPTION 'expected negative weight error';
    EXCEPTION WHEN OTHERS THEN
        GET STACKED DIAGNOSTICS v_err = MESSAGE_TEXT;
        IF position('weight' in v_err) = 0 THEN RAISE EXCEPTION 'unexpected: %', v_err; END IF;
    END;

    BEGIN
        PERFORM shihu_trimmed_mean(ARRAY[1.0, 2.0, 3.0], 0.5);
        RAISE EXCEPTION 'expected trim_fraction error';
    EXCEPTION WHEN OTHERS THEN
        GET STACKED DIAGNOSTICS v_err = MESSAGE_TEXT;
        IF position('0.5' in v_err) = 0 THEN RAISE EXCEPTION 'unexpected: %', v_err; END IF;
    END;

    BEGIN
        PERFORM * FROM shihu_histogram(ARRAY[1.0, 2.0], 0);
        RAISE EXCEPTION 'expected bins error';
    EXCEPTION WHEN OTHERS THEN
        GET STACKED DIAGNOSTICS v_err = MESSAGE_TEXT;
        IF position('bins' in v_err) = 0 THEN RAISE EXCEPTION 'unexpected: %', v_err; END IF;
    END;

    RAISE NOTICE 'ALL 6 ERROR CHECKS PASSED';
END $$;

COMMIT;
