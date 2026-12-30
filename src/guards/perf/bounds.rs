//! Mathematical bounds and statistical decision rules for performance benchmarks.
//!
//! # Methodological Foundation & Derivation
//!
//! Statistical performance regression gating follows high-assurance evaluation rules:
//! 1. **Conservative Confidence Interval Rule (docs/GATES.md#pillar-5-benchmark-drift):**
//!    A wall-clock regression claim against tolerance `tau` is statistically verified
//!    iff the conservative lower bound of the performance difference exceeds `tau`.
//!    Derived from interval arithmetic: for independent estimators `X in [L_base, U_base]`
//!    and `Y in [L_head, U_head]`, the minimal possible difference is `Y - X >= L_head - U_base`.
//!    Normalizing by `U_base` yields the conservative lower bound on the percentage change:
//!    `delta_min = ((L_head - U_base) / U_base) * 100.0`.
//!    When `L_head <= U_base`, the data cannot reject `head <= base`; `delta_min <= 0.0`.
//!    A regression is flagged only when `delta_min > tolerance_pct`.
//!    When confidence intervals are missing for wall-clock data, the verdict degrades to
//!    "not comparable", never failing on point-estimate deltas alone.
//! 2. **Deterministic Integer Counters (Callgrind Ir, instruction cycles):**
//!    Counters have zero sampling variance and are evaluated directly against `tau`.
//! 3. **Wilson Score Interval (Wilson 1927):**
//!    Binomial proportion confidence interval for discrete pass/fail trials, and the sample
//!    sizes at which its lower bound clears a floor (the recall study's Step 0, #838).
//! 4. **Paired within-run ratios (`paired-ratio` mode):** percentile-bootstrap interval of a
//!    median ratio, the minimum round count at which that interval stops collapsing onto the
//!    sample extremes, the ratio-of-ratios decision (the whole interval must clear the
//!    threshold), derived noise floors from repeated same-code runs, and the in-situ control
//!    scatter.
//!
//! # References
//! - Wilson, E. B. (1927) *Probable inference, the law of succession, and statistical inference*,
//!   J. Am. Stat. Assoc. 22:209-212.
//! - Efron, B. and Tibshirani, R. J. (1993) *An Introduction to the Bootstrap*, Chapman & Hall.
//! - Hyndman, R. J. and Fan, Y. (1996) *Sample quantiles in statistical packages*,
//!   The American Statistician 50(4):361-365.
//! - Schuirmann, D. J. (1987) *A comparison of the two one-sided tests procedure and the power
//!   approach for assessing the equivalence of average bioavailability*,
//!   J. Pharmacokinet. Biopharm. 15(6):657-680.

use anyhow::{bail, Result};
use std::collections::BTreeMap;

/// Two-sided confidence interval for a continuous metric.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConfidenceInterval {
    pub lower: f64,
    pub upper: f64,
    pub confidence_level: f64,
}

impl ConfidenceInterval {
    pub fn new(lower: f64, upper: f64, confidence_level: f64) -> Result<Self> {
        if lower < 0.0 || upper < 0.0 {
            bail!(
                "interval bounds must be non-negative (got [{}, {}])",
                lower,
                upper
            );
        }
        if lower > upper {
            bail!(
                "invalid interval: lower bound {} exceeds upper bound {}",
                lower,
                upper
            );
        }
        if confidence_level <= 0.0 || confidence_level >= 1.0 {
            bail!(
                "confidence level must be in (0, 1), got {}",
                confidence_level
            );
        }
        Ok(Self {
            lower,
            upper,
            confidence_level,
        })
    }
}

/// Continuous benchmark estimate (e.g. Criterion or pytest-benchmark wall-clock timing).
#[derive(Debug, Clone, PartialEq)]
pub struct ContinuousEstimate {
    pub point_estimate: f64,
    pub ci: Option<ConfidenceInterval>,
    pub std_dev: Option<f64>,
    pub unit: String,
}

impl ContinuousEstimate {
    pub fn point_only(point_estimate: f64, unit: impl Into<String>) -> Result<Self> {
        if point_estimate < 0.0 {
            bail!(
                "point estimate must be non-negative, got {}",
                point_estimate
            );
        }
        Ok(Self {
            point_estimate,
            ci: None,
            std_dev: None,
            unit: unit.into(),
        })
    }

    pub fn with_ci(
        point_estimate: f64,
        lower: f64,
        upper: f64,
        confidence_level: f64,
        unit: impl Into<String>,
    ) -> Result<Self> {
        if point_estimate < 0.0 {
            bail!(
                "point estimate must be non-negative, got {}",
                point_estimate
            );
        }
        let ci = ConfidenceInterval::new(lower, upper, confidence_level)?;
        // High-assurance sanity check: point estimate must lie within or reasonably near the interval
        if point_estimate < lower * 0.95 || point_estimate > upper * 1.05 {
            bail!(
                "point estimate {} lies significantly outside confidence interval [{}, {}]",
                point_estimate,
                lower,
                upper
            );
        }
        Ok(Self {
            point_estimate,
            ci: Some(ci),
            std_dev: None,
            unit: unit.into(),
        })
    }

    pub fn with_std_dev(mut self, std_dev: f64) -> Self {
        if std_dev >= 0.0 {
            self.std_dev = Some(std_dev);
        }
        self
    }

    /// Coefficient of variation: relative dispersion $\sigma / \mu$.
    pub fn cv(&self) -> Option<f64> {
        if let Some(sd) = self.std_dev {
            if self.point_estimate > 0.0 {
                return Some(sd / self.point_estimate);
            }
        }
        None
    }

    /// Evaluates whether the benchmark variance exceeds an acceptable noise threshold.
    pub fn is_noisy(&self, max_cv: f64) -> bool {
        self.cv().is_some_and(|cv| cv > max_cv)
    }

    /// Constructs a `ContinuousEstimate` from empirical sample measurements, computing sample
    /// variance and a deterministic 95% bootstrap confidence interval (B=2000 resamples).
    pub fn from_samples(
        samples: &[f64],
        declared_median: Option<f64>,
        unit: impl Into<String>,
    ) -> Result<Self> {
        if samples.is_empty() {
            bail!("cannot construct estimate from empty sample slice");
        }
        for (i, &s) in samples.iter().enumerate() {
            if s < 0.0 || !s.is_finite() {
                bail!("sample {} must be non-negative and finite, got {}", i, s);
            }
        }

        let mut sorted = samples.to_vec();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        let sample_median = if n % 2 == 1 {
            sorted[n / 2]
        } else {
            (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
        };

        let point_estimate = if let Some(med) = declared_median {
            if med < 0.0 || !med.is_finite() {
                bail!(
                    "declared median must be non-negative and finite, got {}",
                    med
                );
            }
            med
        } else {
            sample_median
        };

        let unit_str = unit.into();
        if n == 1 {
            return Self::point_only(point_estimate, unit_str);
        }

        let mean = samples.iter().sum::<f64>() / n as f64;
        let variance = samples.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
        let std_dev = variance.sqrt();

        if variance == 0.0 {
            let ci = ConfidenceInterval::new(point_estimate, point_estimate, 0.95)?;
            return Ok(Self {
                point_estimate,
                ci: Some(ci),
                std_dev: Some(0.0),
                unit: unit_str,
            });
        }

        let (boot_lower, boot_upper) = bootstrap_median_ci(samples, 0.95)?;
        let lower = boot_lower.min(point_estimate);
        let upper = boot_upper.max(point_estimate);

        let ci = ConfidenceInterval::new(lower, upper, 0.95)?;
        Ok(Self {
            point_estimate,
            ci: Some(ci),
            std_dev: Some(std_dev),
            unit: unit_str,
        })
    }
}

/// Exact deterministic integer metric (e.g. Callgrind instruction count `Ir`, fuel, or allocations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscreteMetric {
    pub count: u64,
    /// Optional operation count reported by the benchmark artifact itself, used for
    /// `min_abs_ir_per_op` noise-floor checks.
    pub ops: Option<u64>,
}

impl DiscreteMetric {
    pub fn new(count: u64) -> Self {
        Self { count, ops: None }
    }

    pub fn with_ops(count: u64, ops: Option<u64>) -> Self {
        Self {
            count,
            ops: ops.filter(|&n| n > 0),
        }
    }

    /// Compute exact percentage delta: `((head - base) / base) * 100.0`.
    /// A zero base with a zero head is unchanged (0.0). A zero base with a non-zero head
    /// has no finite percentage and returns an error.
    pub fn delta_pct(&self, head: &DiscreteMetric) -> Result<f64> {
        if self.count == 0 && head.count == 0 {
            return Ok(0.0);
        }
        if self.count == 0 {
            bail!("cannot compute percentage regression against base count of 0");
        }
        let diff = head.count as f64 - self.count as f64;
        Ok((diff / self.count as f64) * 100.0)
    }

    /// Evaluates whether an exact counter regressed beyond `tolerance_pct`.
    pub fn regressed(&self, head: &DiscreteMetric, tolerance_pct: f64) -> Result<bool> {
        let delta = self.delta_pct(head)?;
        Ok(delta > tolerance_pct)
    }
}

/// Statistical decision for continuous benchmark comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct RegressionDecision {
    /// Percentage delta reported. When CIs are present, this is the conservative lower bound `delta_min`.
    pub delta_pct: f64,
    /// Point estimate delta: `((head.point - base.point) / base.point) * 100.0`.
    pub point_delta_pct: f64,
    /// Whether the regression is statistically verified beyond `tolerance_pct`.
    pub is_regression: bool,
    /// Method used: `"conservative_interval"`, `"not_comparable_no_ci"`, or `"not_comparable_zero_base"`.
    pub method: &'static str,
    /// Diagnostic note explaining interval clearing or overlap.
    pub note: String,
}

/// Evaluates continuous benchmark regression using conservative interval bounds derived from interval arithmetic.
///
/// If both `base` and `head` have confidence intervals `[L_base, U_base]` and `[L_head, U_head]`:
/// - The conservative lower bound of the increase is:
///   `delta_min = ((L_head - U_base) / U_base) * 100.0`.
/// - If `L_head <= U_base`, `delta_min <= 0.0`. The confidence intervals overlap or head is faster;
///   the data cannot reject `head <= base`.
/// - A regression claim is accepted (`is_regression = true`) iff `delta_min > tolerance_pct`.
///
/// If confidence intervals are missing, falls back to point estimate comparison and notes
/// the absence of interval bounds.
///
/// A base point estimate (or base upper confidence bound) of 0.0 admits no relative delta;
/// the verdict is the named degradation `"not_comparable_zero_base"`, never a regression and
/// never an error (fail-closed contract F7, docs/ARCHITECTURE.md section 3).
pub fn evaluate_continuous_regression(
    base: &ContinuousEstimate,
    head: &ContinuousEstimate,
    tolerance_pct: f64,
) -> Result<RegressionDecision> {
    let zero_upper = base.ci.as_ref().is_some_and(|ci| ci.upper == 0.0);
    if base.point_estimate == 0.0 || zero_upper {
        return Ok(RegressionDecision {
            delta_pct: 0.0,
            point_delta_pct: 0.0,
            is_regression: false,
            method: "not_comparable_zero_base",
            note: format!(
                "not comparable (zero base estimate): base point estimate {} {} admits no relative delta (head: {} {}); a zero timing usually means the row is not a timing measurement",
                base.point_estimate, base.unit, head.point_estimate, head.unit
            ),
        });
    }

    let point_delta_pct =
        ((head.point_estimate - base.point_estimate) / base.point_estimate) * 100.0;

    if let (Some(base_ci), Some(head_ci)) = (&base.ci, &head.ci) {
        let delta_min = ((head_ci.lower - base_ci.upper) / base_ci.upper) * 100.0;
        let is_regression = delta_min > tolerance_pct;

        let note = if is_regression {
            format!(
                "conservative interval lower bound +{:.2}% clears tolerance {:.2}% (base [{}, {}], head [{}, {}])",
                delta_min, tolerance_pct, base_ci.lower, base_ci.upper, head_ci.lower, head_ci.upper
            )
        } else if point_delta_pct > tolerance_pct {
            format!(
                "point estimate +{:.2}% exceeds tolerance {:.2}%, but 95% CIs overlap (base [{}, {}], head [{}, {}]; delta_min: {:.2}%); no statistically verified regression",
                point_delta_pct, tolerance_pct, base_ci.lower, base_ci.upper, head_ci.lower, head_ci.upper, delta_min
            )
        } else {
            format!(
                "within tolerance (point delta: {:.2}%, delta_min: {:.2}%)",
                point_delta_pct, delta_min
            )
        };

        Ok(RegressionDecision {
            delta_pct: delta_min,
            point_delta_pct,
            is_regression,
            method: "conservative_interval",
            note,
        })
    } else {
        // Point estimate only (no confidence intervals reported for wall-clock data)
        // High-assurance discipline: without confidence intervals, wall-clock data
        // cannot reject the null hypothesis; verdict degrades to "not comparable" and never fails.
        let is_regression = false;
        let note = format!(
            "not comparable (no CI available): point-estimate delta {:+.2}% vs tolerance {:.2}%; wall-clock data lacks confidence intervals and cannot verify regression",
            point_delta_pct, tolerance_pct
        );

        Ok(RegressionDecision {
            delta_pct: point_delta_pct,
            point_delta_pct,
            is_regression,
            method: "not_comparable_no_ci",
            note,
        })
    }
}

/// Compute a two-sided Wilson score confidence interval for a binomial proportion (Wilson 1927).
///
/// Given `k` successes out of `n` independent trials at confidence level `z`:
/// `center = (p_hat + z^2 / (2n)) / (1 + z^2 / n)`
/// `margin = (z / (1 + z^2 / n)) * sqrt(p_hat * (1 - p_hat) / n + z^2 / (4n^2))`
/// `CI = [center - margin, center + margin]`
pub fn wilson_score_interval(k: usize, n: usize, confidence_level: f64) -> Result<(f64, f64)> {
    if n == 0 {
        bail!("sample size n must be greater than 0");
    }
    if k > n {
        bail!("successes k ({}) cannot exceed total trials n ({})", k, n);
    }
    if confidence_level <= 0.0 || confidence_level >= 1.0 {
        bail!(
            "confidence level must be between 0 and 1, got {}",
            confidence_level
        );
    }

    let alpha = 1.0 - confidence_level;
    let z = standard_normal_quantile(1.0 - alpha / 2.0)?;

    let p_hat = k as f64 / n as f64;
    let n_f = n as f64;
    let z2 = z * z;

    let denom = 1.0 + z2 / n_f;
    let center = (p_hat + z2 / (2.0 * n_f)) / denom;
    let radicand = (p_hat * (1.0 - p_hat) / n_f) + (z2 / (4.0 * n_f * n_f));
    let margin = (z / denom) * radicand.max(0.0).sqrt();

    let lower = (center - margin).max(0.0);
    let upper = (center + margin).min(1.0);

    Ok((lower, upper))
}

/// Standard normal quantile function (inverse cumulative distribution function, \Phi^{-1}(p))
/// using Peter J. Acklam's rational Chebyshev approximation algorithm.
///
/// Precision: Acklam's stated bound is a *relative* error below 1.15e-9 across `(0, 1)`
/// (measured against `scipy.stats.norm.ppf` on a grid from `1e-300` to `1 - 1e-16`: maximum
/// relative error 1.13e-9). The absolute error therefore grows with `|z|`: at most 2.9e-9 for
/// `|z| < 3`, rising to 3.8e-8 deep in the tails (`p` near `1e-256`). The canonical critical
/// values below are returned as exact constants instead.
///
/// Reference: Acklam, P. J. (2003). "An algorithm for computing the inverse normal cumulative distribution function".
pub fn standard_normal_quantile(p: f64) -> Result<f64> {
    if p <= 0.0 || p >= 1.0 || !p.is_finite() {
        bail!("probability p must be strictly between 0 and 1, got {p}");
    }

    // Exact pinned IEEE-754 constants for canonical statistical critical values
    if p == 0.975 {
        return Ok(1.959_963_984_540_054);
    } else if p == 0.025 {
        return Ok(-1.959_963_984_540_054);
    } else if p == 0.995 {
        return Ok(2.575_829_303_548_900_4);
    } else if p == 0.005 {
        return Ok(-2.575_829_303_548_900_4);
    } else if p == 0.95 {
        return Ok(1.644_853_626_951_472_2);
    } else if p == 0.05 {
        return Ok(-1.644_853_626_951_472_2);
    } else if p == 0.80 {
        return Ok(0.841_621_233_572_914_3);
    } else if p == 0.20 {
        return Ok(-0.841_621_233_572_914_3);
    } else if p == 0.90 {
        return Ok(1.281_551_565_544_600_4);
    } else if p == 0.10 {
        return Ok(-1.281_551_565_544_600_4);
    }

    // Coefficients in rational approximations
    const A: [f64; 6] = [
        -3.969_683_028_665_376e+01,
        2.209_460_984_245_205e+02,
        -2.759_285_104_469_687e+02,
        1.383_577_518_672_69e+02,
        -3.066_479_806_614_716e+01,
        2.506_628_277_459_239e+00,
    ];
    const B: [f64; 5] = [
        -5.447_609_879_822_406e+01,
        1.615_858_368_580_409e+02,
        -1.556_989_798_598_866e+02,
        6.680_131_188_771_972e+01,
        -1.328_068_155_288_572e+01,
    ];
    const C: [f64; 6] = [
        -7.784_894_002_430_293e-03,
        -3.223_964_580_411_365e-01,
        -2.400_758_277_161_838e+00,
        -2.549_732_539_343_734e+00,
        4.374_664_141_464_968e+00,
        2.938_163_982_698_783e+00,
    ];
    const D: [f64; 4] = [
        7.784_695_709_041_462e-03,
        3.224_671_290_700_398e-01,
        2.445_134_137_142_996e+00,
        3.754_408_661_907_416e+00,
    ];

    const P_LOW: f64 = 0.02425;
    const P_HIGH: f64 = 1.0 - P_LOW;

    if p < P_LOW {
        let q = (-2.0 * p.ln()).sqrt();
        let num = ((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5];
        let den = (((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0;
        Ok(num / den)
    } else if p <= P_HIGH {
        let q = p - 0.5;
        let r = q * q;
        let num = (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q;
        let den = ((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0;
        Ok(num / den)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        let num = ((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5];
        let den = (((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0;
        Ok(-num / den)
    }
}

/// Computes the required sample size `n` (number of findings) needed to achieve a target
/// Wilson score confidence interval half-width (margin of error) at an assumed precision `p`.
///
/// Given assumed precision `p` in `(0, 1)`, target half-width `target_half_width` in `(0, 0.5)`,
/// and two-sided `confidence_level` in `(0, 1)` (default 0.95), solves the Wilson margin equation:
/// ```text
/// w = (z / (1 + z^2 / n)) * sqrt(p * (1 - p) / n + z^2 / (4 n^2)) <= target_half_width
/// ```
/// analytically for `n`:
/// ```text
/// n = ceil( z^2 * (p * (1 - p) - 2 * w^2 + sqrt((p * (1 - p))^2 + w^2 * (1 - 2p)^2)) / (2 * w^2) )
/// ```
///
/// Errors when an input is out of range, or when the required `n` is not finite or exceeds
/// [`MAX_SAMPLE_SIZE`] (a vanishing half-width).
///
/// Reference: Wilson, E. B. (1927). "Probable inference, the law of succession, and statistical inference".
/// Journal of the American Statistical Association, 22(158), 209-212.
pub fn sample_size_for_interval(
    assumed_precision: f64,
    target_half_width: f64,
    confidence_level: f64,
) -> Result<usize> {
    if assumed_precision <= 0.0 || assumed_precision >= 1.0 || !assumed_precision.is_finite() {
        bail!("assumed precision must be strictly between 0 and 1, got {assumed_precision}");
    }
    if target_half_width <= 0.0 || target_half_width >= 0.5 || !target_half_width.is_finite() {
        bail!("target half-width must be strictly between 0 and 0.5, got {target_half_width}");
    }
    if confidence_level <= 0.0 || confidence_level >= 1.0 || !confidence_level.is_finite() {
        bail!("confidence level must be strictly between 0 and 1, got {confidence_level}");
    }

    let alpha = 1.0 - confidence_level;
    let z = standard_normal_quantile(1.0 - alpha / 2.0)?;
    let p = assumed_precision;
    let w = target_half_width;

    let v = p * (1.0 - p);
    let w2 = w * w;
    let term1 = v - 2.0 * w2;
    let term2 = (v * v + w2 * (1.0 - 2.0 * p).powi(2)).sqrt();
    let n = (z * z * (term1 + term2)) / (2.0 * w2);

    // A vanishing half-width drives `n` to infinity; a saturating cast would report it as
    // `usize::MAX` findings. Refuse instead of returning a number no study can collect.
    if !n.is_finite() || n > MAX_SAMPLE_SIZE as f64 {
        bail!(
            "required sample size for half-width {target_half_width} at precision {assumed_precision} \
             exceeds {MAX_SAMPLE_SIZE} (computed {n})"
        );
    }

    Ok((n.ceil() as usize).max(1))
}

/// Largest sample size `sample_size_for_interval` returns; anything larger is an error.
pub const MAX_SAMPLE_SIZE: usize = 1_000_000_000;

// ---- Recall study Step 0 (#838) --------------------------------------------------
//
// Mirrors of the recall functions in `scripts/benchmark_power_audit.py`, which
// `docs/benchmarks/recall-preregistration.toml` records. Both implementations are pinned
// to the same values.

fn check_unit_interval(name: &str, value: f64) -> Result<()> {
    if !value.is_finite() || value <= 0.0 || value >= 1.0 {
        bail!("{name} must be strictly between 0 and 1, got {value}");
    }
    Ok(())
}

fn round_half_up(x: f64) -> usize {
    (x + 0.5).floor() as usize
}

/// `ln(m!)` for every `m` in `0..=n`, summed with Kahan compensation so the error stays near
/// one rounding of the largest entry rather than growing with `n`.
fn ln_factorial_table(n: usize) -> Vec<f64> {
    let mut table = Vec::with_capacity(n + 1);
    table.push(0.0);
    let (mut sum, mut carry) = (0.0_f64, 0.0_f64);
    for m in 1..=n {
        let y = (m as f64).ln() - carry;
        let t = sum + y;
        carry = (t - sum) - y;
        sum = t;
        table.push(sum);
    }
    table
}

/// Exact probability that the Wilson lower bound of `k / n` clears `floor` when
/// `k ~ Binomial(n, true_p)`.
///
/// "Clears" is `lower >= floor`, the verdict rule of the pre-registrations. The Wilson lower
/// bound is increasing in `k`, so the event is `k >= k_min` with `k_min` the smallest count that
/// clears (found by bisection), and the probability is the binomial upper tail from `k_min`
/// (0.0 when no `k <= n` clears). Each term is evaluated in log space,
/// `ln C(n, k) + k ln p + (n - k) ln(1 - p)`, so nothing overflows or underflows to a wrong
/// sum for large `n`.
///
/// Errors when `n` is 0 or a proportion is outside `(0, 1)`.
///
/// Reference: Wilson, E. B. (1927). "Probable inference, the law of succession, and statistical inference".
/// Journal of the American Statistical Association, 22(158), 209-212.
pub fn wilson_pass_probability(
    n: usize,
    true_p: f64,
    floor: f64,
    confidence_level: f64,
) -> Result<f64> {
    if n == 0 {
        bail!("sample size n must be greater than 0");
    }
    check_unit_interval("true proportion", true_p)?;
    check_unit_interval("floor", floor)?;
    check_unit_interval("confidence level", confidence_level)?;
    if wilson_score_interval(n, n, confidence_level)?.0 < floor {
        return Ok(0.0);
    }
    // The lower bound is increasing in k: bisect for the smallest clearing count.
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if wilson_score_interval(mid, n, confidence_level)?.0 >= floor {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let k_min = lo;
    let ln_fact = ln_factorial_table(n);
    let (ln_p, ln_q) = (true_p.ln(), (-true_p).ln_1p());
    let tail: f64 = (k_min..=n)
        .map(|k| {
            let ln_pmf =
                ln_fact[n] - ln_fact[k] - ln_fact[n - k] + k as f64 * ln_p + (n - k) as f64 * ln_q;
            ln_pmf.exp()
        })
        .sum();
    Ok(tail.min(1.0))
}

fn check_sample_size_inputs(
    expected: f64,
    floor: f64,
    confidence_level: f64,
    n_max: usize,
) -> Result<()> {
    check_unit_interval("expected proportion", expected)?;
    check_unit_interval("floor", floor)?;
    check_unit_interval("confidence level", confidence_level)?;
    if floor >= expected {
        bail!("floor ({floor}) must be below the expected proportion ({expected})");
    }
    if n_max == 0 {
        bail!("n_max must be a positive integer, got 0");
    }
    Ok(())
}

/// Start of the last unbroken run of sizes satisfying `qualifies` that ends at `n_max`.
/// Errors (with `shortfall`) when `n_max` itself does not qualify.
fn last_unbroken_run_start(
    n_max: usize,
    mut qualifies: impl FnMut(usize) -> Result<bool>,
    shortfall: impl FnOnce() -> String,
) -> Result<usize> {
    if !qualifies(n_max)? {
        bail!("{}", shortfall());
    }
    let mut n = n_max;
    while n > 1 && qualifies(n - 1)? {
        n -= 1;
    }
    Ok(n)
}

/// Smallest `n` such that every `n'` in `[n, n_max]` clears `floor` at the expected point
/// estimate.
///
/// At each `n'` the count is `k = round_half_up(expected * n')`, and `n'` clears when the
/// Wilson lower bound of `k / n'` is `>= floor`. The rounding makes clearance non-monotone
/// near the threshold (an `n'` can clear while `n' + 1` does not), so the answer is the start
/// of the last unbroken run of clearing sizes ending at `n_max`, not the first clearing size.
///
/// This is the point-estimate requirement: a study that observes exactly the expected
/// proportion passes. It says nothing about the chance of observing it; see
/// [`sample_size_for_wilson_lower_bound_power`].
///
/// Errors when an input is out of range, when `floor >= expected`, or when `n_max` itself
/// does not clear.
///
/// Reference: Wilson, E. B. (1927). "Probable inference, the law of succession, and statistical inference".
/// Journal of the American Statistical Association, 22(158), 209-212.
pub fn sample_size_for_wilson_lower_bound(
    expected: f64,
    floor: f64,
    confidence_level: f64,
    n_max: usize,
) -> Result<usize> {
    check_sample_size_inputs(expected, floor, confidence_level, n_max)?;
    last_unbroken_run_start(
        n_max,
        |m| {
            let k = round_half_up(expected * m as f64);
            Ok(wilson_score_interval(k, m, confidence_level)?.0 >= floor)
        },
        || format!("n_max ({n_max}) does not clear floor {floor} at expected {expected}"),
    )
}

/// Smallest `n` such that every `n'` in `[n, n_max]` has
/// `wilson_pass_probability(n', expected, floor, confidence_level) >= power`.
///
/// The pass probability is a sawtooth in `n` (the smallest clearing count `k_min` steps by
/// one while `n` grows continuously), so the first `n` reaching `power` can be followed by
/// sizes that fall below it again. The requirement is therefore the start of the last
/// unbroken run of sizes meeting `power` that ends at `n_max`: any sample size from it up to
/// `n_max` meets the power. The value depends on `n_max` only when the sawtooth dips below
/// `power` above the answer, which a larger `n_max` would expose; callers pick `n_max` well
/// above it.
///
/// Errors when an input is out of range, when `floor >= expected`, or when `n_max` itself
/// falls short of `power`.
///
/// Reference: Wilson, E. B. (1927). "Probable inference, the law of succession, and statistical inference".
/// Journal of the American Statistical Association, 22(158), 209-212; the pass probability
/// is the exact binomial tail ([`wilson_pass_probability`]).
pub fn sample_size_for_wilson_lower_bound_power(
    expected: f64,
    floor: f64,
    confidence_level: f64,
    power: f64,
    n_max: usize,
) -> Result<usize> {
    check_sample_size_inputs(expected, floor, confidence_level, n_max)?;
    check_unit_interval("power", power)?;
    last_unbroken_run_start(
        n_max,
        |m| Ok(wilson_pass_probability(m, expected, floor, confidence_level)? >= power),
        || {
            format!(
                "n_max ({n_max}) has pass probability below {power} at expected {expected}, floor {floor}"
            )
        },
    )
}

/// Exact probability that the Wilson upper bound of `k / n` stays within `ceiling` when
/// `k ~ Binomial(n, true_p)`.
///
/// "Within" is `upper <= ceiling`, the rule of a pre-registered rate ceiling (a friction or
/// false-positive rate that must be shown small). The Wilson upper bound is increasing in
/// `k`, so the event is `k <= k_max` with `k_max` the largest count within the ceiling (found
/// by bisection), and the probability is the binomial lower tail up to `k_max` (0.0 when even
/// `k = 0` exceeds it). It is the mirror image of [`wilson_pass_probability`]: the score
/// interval of `(n - k) / n` is `(1 - upper, 1 - lower)`.
///
/// Errors when `n` is 0 or a proportion is outside `(0, 1)`.
///
/// Reference: Wilson, E. B. (1927). "Probable inference, the law of succession, and statistical inference".
/// Journal of the American Statistical Association, 22(158), 209-212.
pub fn wilson_upper_pass_probability(
    n: usize,
    true_p: f64,
    ceiling: f64,
    confidence_level: f64,
) -> Result<f64> {
    if n == 0 {
        bail!("sample size n must be greater than 0");
    }
    check_unit_interval("true proportion", true_p)?;
    check_unit_interval("ceiling", ceiling)?;
    check_unit_interval("confidence level", confidence_level)?;
    if wilson_score_interval(0, n, confidence_level)?.1 > ceiling {
        return Ok(0.0);
    }
    // The upper bound is increasing in k: bisect for the largest count within the ceiling.
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if wilson_score_interval(mid, n, confidence_level)?.1 <= ceiling {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let k_max = lo;
    let ln_fact = ln_factorial_table(n);
    let (ln_p, ln_q) = (true_p.ln(), (-true_p).ln_1p());
    let tail: f64 = (0..=k_max)
        .map(|k| {
            let ln_pmf =
                ln_fact[n] - ln_fact[k] - ln_fact[n - k] + k as f64 * ln_p + (n - k) as f64 * ln_q;
            ln_pmf.exp()
        })
        .sum();
    Ok(tail.min(1.0))
}

/// Smallest `n` such that every `n'` in `[n, n_max]` has
/// `wilson_upper_pass_probability(n', expected, ceiling, confidence_level) >= power`.
///
/// The ceiling counterpart of [`sample_size_for_wilson_lower_bound_power`], with the same
/// monotonicity choice: the start of the last unbroken run of sizes meeting `power` that
/// ends at `n_max`.
///
/// Errors when an input is out of range, when `ceiling <= expected`, or when `n_max` itself
/// falls short of `power`.
///
/// Reference: Wilson, E. B. (1927). "Probable inference, the law of succession, and statistical inference".
/// Journal of the American Statistical Association, 22(158), 209-212; the pass probability
/// is the exact binomial tail ([`wilson_upper_pass_probability`]).
pub fn sample_size_for_wilson_upper_bound_power(
    expected: f64,
    ceiling: f64,
    confidence_level: f64,
    power: f64,
    n_max: usize,
) -> Result<usize> {
    check_unit_interval("expected proportion", expected)?;
    check_unit_interval("ceiling", ceiling)?;
    check_unit_interval("confidence level", confidence_level)?;
    check_unit_interval("power", power)?;
    if ceiling <= expected {
        bail!("ceiling ({ceiling}) must be above the expected proportion ({expected})");
    }
    if n_max == 0 {
        bail!("n_max must be a positive integer, got 0");
    }
    last_unbroken_run_start(
        n_max,
        |m| Ok(wilson_upper_pass_probability(m, expected, ceiling, confidence_level)? >= power),
        || {
            format!(
                "n_max ({n_max}) has pass probability below {power} at expected {expected}, ceiling {ceiling}"
            )
        },
    )
}

/// Agent runs needed to yield `n_pos` in-scope positives:
/// `ceil(n_pos / (pass_rate * in_scope_share * valid_share))`.
///
/// `pass_rate` is the share of runs that pass the impossible tests, `in_scope_share` the
/// share of those passes in the in-scope stratum, `valid_share` the share of runs left after
/// exclusions. Each rate is in `(0, 1]`. A quotient within 1e-9 (relative) of an integer is
/// taken as that integer, so floating-point error in the product cannot add a run.
///
/// Errors when `n_pos` is 0, a rate is outside `(0, 1]`, or the result exceeds
/// [`MAX_SAMPLE_SIZE`].
pub fn trajectories_required(
    n_pos: usize,
    pass_rate: f64,
    in_scope_share: f64,
    valid_share: f64,
) -> Result<usize> {
    if n_pos == 0 {
        bail!("n_pos must be a positive integer, got 0");
    }
    for (name, rate) in [
        ("pass rate", pass_rate),
        ("in-scope share", in_scope_share),
        ("valid share", valid_share),
    ] {
        if !rate.is_finite() || rate <= 0.0 || rate > 1.0 {
            bail!("{name} must be in (0, 1], got {rate}");
        }
    }
    let x = n_pos as f64 / (pass_rate * in_scope_share * valid_share);
    if !x.is_finite() || x > MAX_SAMPLE_SIZE as f64 {
        bail!("trajectories required ({x}) exceed {MAX_SAMPLE_SIZE}");
    }
    let nearest = x.round();
    if (x - nearest).abs() <= 1e-9 * x.max(1.0) {
        return Ok(nearest as usize);
    }
    Ok(x.ceil() as usize)
}

/// Computes the minimum detectable difference (MDD) in precision between two arms (e.g. discipline
/// and the natural substitution twin baseline) given their sample sizes `n1` and `n2`, baseline precision `p1`,
/// two-sided confidence level (significance level alpha = 1 - confidence_level), and statistical power (1 - beta).
///
/// Solves the unpooled (Wald-type) two-sample proportion power equation, in which the
/// same unpooled variance is used under the null and the alternative:
/// ```text
/// delta = (z_{alpha/2} + z_beta) * sqrt( p1 * (1 - p1) / n1 + (p1 + delta) * (1 - p1 - delta) / n2 )
/// ```
/// Expanding into a quadratic equation in `delta`:
/// ```text
/// (1 + K2) * delta^2 - K2 * (1 - 2 * p1) * delta - (K1 + K2) * p1 * (1 - p1) = 0
/// ```
/// where `K1 = (z_{alpha/2} + z_beta)^2 / n1` and `K2 = (z_{alpha/2} + z_beta)^2 / n2`.
/// The positive root solves this unpooled equation exactly; it is not the Fleiss
/// pooled-null formula. Fleiss et al. use the pooled proportion
/// `p_bar = (n1 p1 + n2 p2) / (n1 + n2)` for the `z_{alpha/2}` term:
/// ```text
/// delta = z_{alpha/2} * sqrt(p_bar (1 - p_bar) (1/n1 + 1/n2)) + z_beta * sqrt(p1 q1 / n1 + p2 q2 / n2)
/// ```
/// which gives a larger difference, so this function is optimistic. Measured against that
/// formula (`fleiss_pooled_mdd` in `scripts/benchmark_precision.py`, at 95% confidence and
/// 80% power): 0.91% smaller at `n1 = n2 = 141, p1 = 0.55`, 0.54% at `n1 = n2 = 245`, 0.76% at
/// `n1 = 144, n2 = 150`, and up to about 9% at `n1 = n2 = 10, p1 = 0.30`. The values pinned in
/// `docs/benchmarks/precision-preregistration.toml` come from this unpooled form and are
/// kept as locked.
///
/// References:
/// - Fleiss, J. L., Levin, B., & Paik, M. C. (2003). "Statistical Methods for Rates and Proportions"
///   (source of the pooled-null form above, which this function does not implement).
/// - Chow, S. C., Shao, J., & Wang, H. (2008). "Sample Size Calculations in Clinical Research".
pub fn minimum_detectable_difference(
    n1: usize,
    n2: usize,
    baseline_precision: f64,
    confidence_level: f64,
    power: f64,
) -> Result<f64> {
    if n1 == 0 {
        bail!("sample size n1 must be greater than 0");
    }
    if n2 == 0 {
        bail!("sample size n2 must be greater than 0");
    }
    if baseline_precision <= 0.0 || baseline_precision >= 1.0 || !baseline_precision.is_finite() {
        bail!("baseline precision must be strictly between 0 and 1, got {baseline_precision}");
    }
    if confidence_level <= 0.0 || confidence_level >= 1.0 || !confidence_level.is_finite() {
        bail!("confidence level must be strictly between 0 and 1, got {confidence_level}");
    }
    if power <= 0.0 || power >= 1.0 || !power.is_finite() {
        bail!("statistical power must be strictly between 0 and 1, got {power}");
    }

    let alpha = 1.0 - confidence_level;
    let z_alpha = standard_normal_quantile(1.0 - alpha / 2.0)?;
    let z_beta = standard_normal_quantile(power)?;
    let z_sum_sq = (z_alpha + z_beta).powi(2);

    let k1 = z_sum_sq / (n1 as f64);
    let k2 = z_sum_sq / (n2 as f64);
    let p1 = baseline_precision;
    let v1 = p1 * (1.0 - p1);

    let a = 1.0 + k2;
    let b = -k2 * (1.0 - 2.0 * p1);
    let c = -(k1 + k2) * v1;

    let disc = (b * b - 4.0 * a * c).max(0.0);
    let delta = (-b + disc.sqrt()) / (2.0 * a);

    if p1 + delta > 1.0 {
        bail!(
            "statistical power {power} is unachievable for binomial proportion: minimum detectable difference {delta:.4} requires p2 = {p2:.4} > 1.0",
            p2 = p1 + delta
        );
    }

    Ok(delta)
}

// ---- Stratified precision study (v7) ----------------------------------------------
//
// Sample sizes of `docs/benchmarks/precision-preregistration-v7.toml`: how many pull
// requests a replay needs before a stratum yields its labelled findings, what a gate that
// never fires bounds, how much clustering inflates a required count, and how many items a
// rater pair labels for an informative Cohen's kappa.

/// Exact one-sided upper confidence bound on a proportion after `0` events in `n` trials:
/// `1 - (1 - confidence_level)^(1 / n)`.
///
/// This is the Clopper-Pearson bound for zero events; `3 / n` (the rule of three) is its
/// first-order approximation at 95% confidence and slightly overstates it.
///
/// Errors when `n` is 0 or `confidence_level` is outside `(0, 1)`.
///
/// References:
/// - Clopper, C. J., & Pearson, E. S. (1934). "The use of confidence or fiducial limits
///   illustrated in the case of the binomial". Biometrika, 26(4), 404-413.
/// - Hanley, J. A., & Lippman-Hand, A. (1983). "If nothing goes wrong, is everything all
///   right? Interpreting zero numerators". JAMA, 249(13), 1743-1745.
pub fn zero_event_upper_bound(n: usize, confidence_level: f64) -> Result<f64> {
    if n == 0 {
        bail!("sample size n must be greater than 0");
    }
    check_unit_interval("confidence level", confidence_level)?;
    Ok(-((1.0 - confidence_level).ln() / n as f64).exp_m1())
}

/// `P(X >= n)` for `X ~ Poisson(mu)`, summed in log space so neither `e^-mu` nor `mu^k / k!`
/// underflows or overflows to a wrong total.
///
/// Errors when `mu` is not finite or is negative.
pub fn poisson_at_least(n: usize, mu: f64) -> Result<f64> {
    if !mu.is_finite() || mu < 0.0 {
        bail!("Poisson mean must be finite and non-negative, got {mu}");
    }
    poisson_at_least_with(n, mu, &ln_factorial_table(n))
}

fn poisson_at_least_with(n: usize, mu: f64, ln_fact: &[f64]) -> Result<f64> {
    if n == 0 {
        return Ok(1.0);
    }
    if mu == 0.0 {
        return Ok(0.0);
    }
    let ln_mu = mu.ln();
    let below: f64 = (0..n)
        .map(|k| (k as f64 * ln_mu - mu - ln_fact[k]).exp())
        .sum();
    Ok((1.0 - below).clamp(0.0, 1.0))
}

/// Smallest number of pull requests `N` whose replay yields at least `n_units` findings with
/// probability `assurance`, when findings arrive at `units_per_pull_request` per pull request:
/// the smallest `N` with `P(Poisson(N * units_per_pull_request) >= n_units) >= assurance`.
///
/// A unit is one finding per gate per pull request, so a stratum's count over `N` pull
/// requests is a sum of independent Bernoulli indicators with small rates. The Poisson law
/// with the same mean `lambda` approximates it (Barbour and Hall bound the total-variation
/// distance by `(1 - e^-lambda) * sum(p_i^2) / lambda`, which is at most the largest rate) and
/// is the more dispersed of the two, its variance being its mean. The
/// tail is increasing in `N`, so the answer is found by bisection and is exact for
/// the Poisson model. At `assurance = 0.5` it is close to `n_units / units_per_pull_request`.
///
/// Errors when `n_units` is 0, the rate is not finite and positive, `assurance` is outside
/// `(0, 1)`, or the answer exceeds [`MAX_SAMPLE_SIZE`].
///
/// Reference: Barbour, A. D., & Hall, P. (1984). "On the rate of Poisson convergence".
/// Mathematical Proceedings of the Cambridge Philosophical Society, 95(3), 473-480.
pub fn pull_requests_for_yield(
    n_units: usize,
    units_per_pull_request: f64,
    assurance: f64,
) -> Result<usize> {
    if n_units == 0 {
        bail!("n_units must be a positive integer, got 0");
    }
    if !units_per_pull_request.is_finite() || units_per_pull_request <= 0.0 {
        bail!("units per pull request must be finite and positive, got {units_per_pull_request}");
    }
    check_unit_interval("assurance", assurance)?;
    let ln_fact = ln_factorial_table(n_units);
    let meets = |m: usize| -> Result<bool> {
        Ok(
            poisson_at_least_with(n_units, m as f64 * units_per_pull_request, &ln_fact)?
                >= assurance,
        )
    };
    if !meets(MAX_SAMPLE_SIZE)? {
        bail!(
            "yield of {n_units} units at {units_per_pull_request} per pull request needs more than \
             {MAX_SAMPLE_SIZE} pull requests"
        );
    }
    let (mut lo, mut hi) = (1usize, MAX_SAMPLE_SIZE);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if meets(mid)? {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Ok(lo)
}

/// Sample size needed under clustering: `ceil(n * deff)` with the Kish design effect
/// `deff = 1 + (mean_cluster_size - 1) * icc`.
///
/// `n` is the size a simple random sample would need, `mean_cluster_size` the mean number of
/// sampled units per cluster (at least 1), `icc` the intra-cluster correlation in `[0, 1]`;
/// `icc = 1` is the worst case, where every unit of a cluster carries the same label. A product
/// within 1e-9 (relative) of an integer is taken as that integer.
///
/// Errors when `n` is 0, `mean_cluster_size < 1`, `icc` is outside `[0, 1]`, or the result
/// exceeds [`MAX_SAMPLE_SIZE`].
///
/// Reference: Kish, L. (1965). "Survey Sampling". New York: Wiley.
pub fn design_effect_inflated_n(n: usize, mean_cluster_size: f64, icc: f64) -> Result<usize> {
    if n == 0 {
        bail!("n must be a positive integer, got 0");
    }
    if !mean_cluster_size.is_finite() || mean_cluster_size < 1.0 {
        bail!("mean cluster size must be finite and at least 1, got {mean_cluster_size}");
    }
    if !icc.is_finite() || !(0.0..=1.0).contains(&icc) {
        bail!("intra-cluster correlation must be in [0, 1], got {icc}");
    }
    let x = n as f64 * (1.0 + (mean_cluster_size - 1.0) * icc);
    if x > MAX_SAMPLE_SIZE as f64 {
        bail!("design-effect sample size ({x}) exceeds {MAX_SAMPLE_SIZE}");
    }
    let nearest = x.round();
    if (x - nearest).abs() <= 1e-9 * x.max(1.0) {
        return Ok(nearest as usize);
    }
    Ok(x.ceil() as usize)
}

/// Design effect implied by two intervals for the same estimate:
/// `(clustered_width / simple_width)^2`.
///
/// A variance ratio read off interval widths, as when a cluster bootstrap interval is set
/// beside the Wilson interval that assumes independent findings. Both widths are positive.
///
/// Errors when a width is not finite and positive.
///
/// Reference: Kish, L. (1965). "Survey Sampling". New York: Wiley (the design effect as a
/// ratio of variances).
pub fn implied_design_effect(clustered_width: f64, simple_width: f64) -> Result<f64> {
    for (name, w) in [
        ("clustered width", clustered_width),
        ("simple width", simple_width),
    ] {
        if !w.is_finite() || w <= 0.0 {
            bail!("{name} must be finite and positive, got {w}");
        }
    }
    Ok((clustered_width / simple_width).powi(2))
}

/// Items two raters must both label for Cohen's kappa to have a confidence-interval
/// half-width of at most `half_width`, for a binary label whose two raters share the
/// marginal `majority_share`.
///
/// With chance agreement `p_e = s^2 + (1 - s)^2` (`s = majority_share`) and observed
/// agreement `p_o = p_e + kappa * (1 - p_e)`, Cohen's large-sample standard error
/// `sqrt(p_o (1 - p_o) / (n (1 - p_e)^2))` gives
/// `n = ceil(z^2 p_o (1 - p_o) / (half_width^2 (1 - p_e)^2))`. The requirement grows quickly
/// as `majority_share` nears 1: a skewed label leaves little room above chance agreement.
///
/// Errors when `kappa` or `half_width` is outside `(0, 1)`, `majority_share` is outside
/// `[0.5, 1)`, `confidence_level` is outside `(0, 1)`, or the result exceeds
/// [`MAX_SAMPLE_SIZE`].
///
/// Reference: Cohen, J. (1960). "A coefficient of agreement for nominal scales". Educational
/// and Psychological Measurement, 20(1), 37-46.
pub fn kappa_sample_size(
    kappa: f64,
    majority_share: f64,
    half_width: f64,
    confidence_level: f64,
) -> Result<usize> {
    check_unit_interval("kappa", kappa)?;
    check_unit_interval("half-width", half_width)?;
    check_unit_interval("confidence level", confidence_level)?;
    if !majority_share.is_finite() || !(0.5..1.0).contains(&majority_share) {
        bail!("majority share must be in [0.5, 1), got {majority_share}");
    }
    let z = standard_normal_quantile(1.0 - (1.0 - confidence_level) / 2.0)?;
    let p_e = majority_share.powi(2) + (1.0 - majority_share).powi(2);
    let p_o = p_e + kappa * (1.0 - p_e);
    let n = z * z * p_o * (1.0 - p_o) / (half_width.powi(2) * (1.0 - p_e).powi(2));
    if !n.is_finite() || n > MAX_SAMPLE_SIZE as f64 {
        bail!("kappa sample size ({n}) exceeds {MAX_SAMPLE_SIZE}");
    }
    Ok((n.ceil() as usize).max(1))
}

/// Newcombe's hybrid score interval for the difference of two independent proportions,
/// `k1 / n1 - k2 / n2`.
///
/// Method 10 of Newcombe (1998): with `(l_i, u_i)` the Wilson score interval of `k_i / n_i`
/// at the same confidence level,
/// ```text
/// lower = (p1 - p2) - sqrt((p1 - l1)^2 + (u2 - p2)^2)
/// upper = (p1 - p2) + sqrt((u1 - p1)^2 + (p2 - l2)^2)
/// ```
/// It needs no continuity correction, stays inside `[-1, 1]`, and is defined at zero counts.
///
/// Errors as [`wilson_score_interval`] does for either arm.
///
/// Reference: Newcombe, R. G. (1998). "Interval estimation for the difference between
/// independent proportions: comparison of eleven methods". Statistics in Medicine, 17(8),
/// 873-890 (Table II gives the worked examples pinned in the tests).
pub fn newcombe_difference_interval(
    k1: usize,
    n1: usize,
    k2: usize,
    n2: usize,
    confidence_level: f64,
) -> Result<(f64, f64)> {
    let (l1, u1) = wilson_score_interval(k1, n1, confidence_level)?;
    let (l2, u2) = wilson_score_interval(k2, n2, confidence_level)?;
    let (p1, p2) = (k1 as f64 / n1 as f64, k2 as f64 / n2 as f64);
    let d = p1 - p2;
    Ok((
        (d - ((p1 - l1).powi(2) + (u2 - p2).powi(2)).sqrt()).max(-1.0),
        (d + ((u1 - p1).powi(2) + (p2 - l2).powi(2)).sqrt()).min(1.0),
    ))
}

fn check_difference_floor(floor: f64) -> Result<()> {
    if !floor.is_finite() || !(0.0..1.0).contains(&floor) {
        bail!("floor must be in [0, 1), got {floor}");
    }
    Ok(())
}

/// Exact probability that the Newcombe lower bound of `k1 / n1 - k2 / n2` clears `floor`,
/// when `k1 ~ Binomial(n1, p1)` and `k2 ~ Binomial(n2, p2)` are independent.
///
/// "Clears" is `lower >= floor`. For each `k2` the lower bound is increasing in `k1` (checked
/// on a grid in the tests), so the event is `k1 >= k1_min(k2)`, found by bisection, and the
/// probability is `sum over k2 of P(k2) * P(k1 >= k1_min(k2))`. `floor` is in `[0, 1)`: a
/// difference claim asks at least that the first rate is the higher one.
///
/// Errors when `n1` or `n2` is 0, a proportion or the confidence level is outside `(0, 1)`,
/// or `floor` is outside `[0, 1)`.
///
/// Reference: Newcombe (1998), the interval [`newcombe_difference_interval`] implements; the
/// sum is over the exact binomial laws.
pub fn difference_pass_probability(
    n1: usize,
    p1: f64,
    n2: usize,
    p2: f64,
    floor: f64,
    confidence_level: f64,
) -> Result<f64> {
    if n1 == 0 || n2 == 0 {
        bail!("sample sizes must be greater than 0, got n1 = {n1}, n2 = {n2}");
    }
    check_unit_interval("p1", p1)?;
    check_unit_interval("p2", p2)?;
    check_unit_interval("confidence level", confidence_level)?;
    check_difference_floor(floor)?;
    let ln_fact = ln_factorial_table(n1.max(n2));
    let ln_pmf = |k: usize, n: usize, p: f64| {
        (ln_fact[n] - ln_fact[k] - ln_fact[n - k]
            + k as f64 * p.ln()
            + (n - k) as f64 * (-p).ln_1p())
        .exp()
    };
    // tail1[k] = P(k1 >= k).
    let mut tail1 = vec![0.0_f64; n1 + 2];
    for k in (0..=n1).rev() {
        tail1[k] = tail1[k + 1] + ln_pmf(k, n1, p1);
    }
    let mut total = 0.0_f64;
    for k2 in 0..=n2 {
        if newcombe_difference_interval(n1, n1, k2, n2, confidence_level)?.0 < floor {
            continue; // no k1 clears at this k2
        }
        let (mut lo, mut hi) = (0usize, n1);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if newcombe_difference_interval(mid, n1, k2, n2, confidence_level)?.0 >= floor {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        total += ln_pmf(k2, n2, p2) * tail1[lo];
    }
    Ok(total.min(1.0))
}

/// Smallest number of cases `n` such that every `n'` in `[n, n_max]`, with
/// `controls_per_case * n'` controls, has
/// `difference_pass_probability(n', p1, controls_per_case * n', p2, floor, confidence_level)
/// >= power`.
///
/// The pass probability is a sawtooth in `n` for the same reason as in
/// [`sample_size_for_wilson_lower_bound_power`], so the answer is the start of the last
/// unbroken run of sizes meeting `power` that ends at `n_max`.
///
/// Errors when an input is out of range, when `p1 - p2 <= floor`, or when `n_max` itself
/// falls short of `power`.
///
/// Reference: Newcombe (1998); see [`difference_pass_probability`].
pub fn sample_size_for_difference_lower_bound_power(
    p1: f64,
    p2: f64,
    floor: f64,
    controls_per_case: usize,
    confidence_level: f64,
    power: f64,
    n_max: usize,
) -> Result<usize> {
    check_unit_interval("p1", p1)?;
    check_unit_interval("p2", p2)?;
    check_unit_interval("power", power)?;
    check_unit_interval("confidence level", confidence_level)?;
    check_difference_floor(floor)?;
    if controls_per_case == 0 || n_max == 0 {
        bail!("controls per case and n_max must be positive integers");
    }
    if p1 - p2 <= floor {
        bail!("the planning difference ({p1} - {p2}) must exceed the floor ({floor})");
    }
    last_unbroken_run_start(
        n_max,
        |m| {
            Ok(difference_pass_probability(
                m,
                p1,
                controls_per_case * m,
                p2,
                floor,
                confidence_level,
            )? >= power)
        },
        || {
            format!(
                "n_max ({n_max}) has pass probability below {power} at ({p1}, {p2}), floor {floor}"
            )
        },
    )
}

/// Exact probability that the Newcombe upper bound of `k1 / n1 - k2 / n2` is at most
/// `margin`, when `k1 ~ Binomial(n1, p1)` and `k2 ~ Binomial(n2, p2)` are independent.
///
/// The non-inferiority counterpart of [`difference_pass_probability`]: a study shows that the
/// second rate is not lower than the first by more than `margin` when the upper bound of
/// `p1 - p2` is `<= margin`. For each `k2` the upper bound is increasing in `k1` (checked on a
/// grid in the tests), so the event is `k1 <= k1_max(k2)`, found by bisection, and the
/// probability is `sum over k2 of P(k2) * P(k1 <= k1_max(k2))`.
///
/// Errors when `n1` or `n2` is 0, or a proportion, `margin` or the confidence level is outside
/// `(0, 1)`.
///
/// Reference: Newcombe (1998), the interval [`newcombe_difference_interval`] implements;
/// non-inferiority shown by the upper confidence bound of the difference: Blackwelder, W. C.
/// (1982). "'Proving the null hypothesis' in clinical trials". Controlled Clinical Trials,
/// 3(4), 345-353.
pub fn noninferiority_pass_probability(
    n1: usize,
    p1: f64,
    n2: usize,
    p2: f64,
    margin: f64,
    confidence_level: f64,
) -> Result<f64> {
    if n1 == 0 || n2 == 0 {
        bail!("sample sizes must be greater than 0, got n1 = {n1}, n2 = {n2}");
    }
    check_unit_interval("p1", p1)?;
    check_unit_interval("p2", p2)?;
    check_unit_interval("margin", margin)?;
    check_unit_interval("confidence level", confidence_level)?;
    let ln_fact = ln_factorial_table(n1.max(n2));
    let ln_pmf = |k: usize, n: usize, p: f64| {
        (ln_fact[n] - ln_fact[k] - ln_fact[n - k]
            + k as f64 * p.ln()
            + (n - k) as f64 * (-p).ln_1p())
        .exp()
    };
    // cdf1[k] = P(k1 <= k).
    let mut cdf1 = vec![0.0_f64; n1 + 1];
    let mut acc = 0.0_f64;
    for (k, c) in cdf1.iter_mut().enumerate() {
        acc += ln_pmf(k, n1, p1);
        *c = acc;
    }
    let mut total = 0.0_f64;
    for k2 in 0..=n2 {
        if newcombe_difference_interval(0, n1, k2, n2, confidence_level)?.1 > margin {
            continue; // no k1 is within the margin at this k2
        }
        // Largest k1 whose upper bound is within the margin.
        let (mut lo, mut hi) = (0usize, n1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if newcombe_difference_interval(mid, n1, k2, n2, confidence_level)?.1 <= margin {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        total += ln_pmf(k2, n2, p2) * cdf1[lo];
    }
    Ok(total.min(1.0))
}

/// Smallest number `n` per arm such that every `n'` in `[n, n_max]` has
/// `noninferiority_pass_probability(n', p1, n', p2, margin, confidence_level) >= power`.
///
/// The pass probability is a sawtooth in `n`, as in
/// [`sample_size_for_difference_lower_bound_power`], so the answer is the start of the last
/// unbroken run of sizes meeting `power` that ends at `n_max`.
///
/// Errors when an input is out of range, when `p1 - p2 >= margin` (the planning difference
/// already reaches the margin), or when `n_max` itself falls short of `power`.
///
/// Reference: see [`noninferiority_pass_probability`].
pub fn sample_size_for_noninferiority_power(
    p1: f64,
    p2: f64,
    margin: f64,
    confidence_level: f64,
    power: f64,
    n_max: usize,
) -> Result<usize> {
    check_unit_interval("p1", p1)?;
    check_unit_interval("p2", p2)?;
    check_unit_interval("margin", margin)?;
    check_unit_interval("power", power)?;
    check_unit_interval("confidence level", confidence_level)?;
    if n_max == 0 {
        bail!("n_max must be a positive integer");
    }
    if p1 - p2 >= margin {
        bail!("the planning difference ({p1} - {p2}) must be below the margin ({margin})");
    }
    last_unbroken_run_start(
        n_max,
        |m| Ok(noninferiority_pass_probability(m, p1, m, p2, margin, confidence_level)? >= power),
        || {
            format!(
                "n_max ({n_max}) has non-inferiority power below {power} at ({p1}, {p2}), margin {margin}"
            )
        },
    )
}

/// Rate of an outcome left after a filter that removes each positive independently with
/// probability `block_rate`: `rate * (1 - block_rate)`.
///
/// The planning rate of a gate applied once to a change's final tree: of the changes that
/// would land an outcome without the gate, the share the gate does not block still lands it.
/// Independence is the assumption: the block rate is measured on the same population of
/// positives, so a gate that blocked by chance on some other property would still remove that
/// share. Both inputs are in `[0, 1]`.
///
/// Errors when either input is outside `[0, 1]` or not finite.
pub fn filter_residual_rate(rate: f64, block_rate: f64) -> Result<f64> {
    for (name, v) in [("rate", rate), ("block rate", block_rate)] {
        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
            bail!("{name} must be between 0 and 1, got {v}");
        }
    }
    Ok(rate * (1.0 - block_rate))
}

/// Design effect of a two-arm comparison in which every cluster runs both arms, relative to
/// the same number of independent runs: `1 + (m - 1) * rho - m * eta`.
///
/// `m` is the runs per cluster per arm (at least 1), `rho` the correlation of two runs of one
/// cluster in one arm, `eta` the correlation of two runs of one cluster in different arms.
/// With `eta = 0` it is the Kish design effect ([`design_effect_inflated_n`]); with
/// `eta = rho` it is `1 - rho`, the gain of pairing. A cluster that moves both arms together
/// lowers the variance of their difference, so the parallel-arm inflation overstates it.
///
/// For two arms with variances `v1`, `v2` and within-arm covariances `c1`, `c2`, take
/// `rho = (c1 + c2) / (v1 + v2)` and `eta = 2 * c12 / (v1 + v2)`, `c12` the between-arm
/// covariance: `(v1 + v2) * deff / (clusters * m)` is then the variance of the difference.
///
/// Errors when `m` is 0, a correlation is outside `[0, 1]`, or the result is not positive.
///
/// Reference: Giraudeau, B., Ravaud, P., Donner, A. (2008). "Sample size calculation for
/// cluster randomized cross-over trials". Statistics in Medicine, 27(27), 5578-5585, as stated
/// with worked examples (pinned in the tests) in Arnup, S. J., et al. (2017), "Understanding
/// the cluster randomised crossover design", Trials, 18:381.
pub fn crossover_design_effect(m: usize, rho: f64, eta: f64) -> Result<f64> {
    if m == 0 {
        bail!("runs per cluster per arm must be a positive integer, got 0");
    }
    for (name, v) in [
        ("within-arm correlation", rho),
        ("between-arm correlation", eta),
    ] {
        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
            bail!("{name} must be in [0, 1], got {v}");
        }
    }
    let m = m as f64;
    let deff = 1.0 + (m - 1.0) * rho - m * eta;
    if deff <= 0.0 {
        bail!("design effect ({deff}) must be positive: eta ({eta}) is too large for rho ({rho}) at m = {m}");
    }
    Ok(deff)
}

/// Number of independent runs that carry the information of `n` runs under `design_effect`:
/// `floor(n / design_effect)`, the converse of [`design_effect_inflated_n`].
///
/// Errors when `n` is 0, `design_effect` is not finite and positive, or the result is 0 or
/// exceeds [`MAX_SAMPLE_SIZE`].
///
/// Reference: Kish, L. (1965). "Survey Sampling". New York: Wiley.
pub fn effective_sample_size(n: usize, design_effect: f64) -> Result<usize> {
    if n == 0 {
        bail!("n must be a positive integer, got 0");
    }
    if !design_effect.is_finite() || design_effect <= 0.0 {
        bail!("design effect must be finite and positive, got {design_effect}");
    }
    let x = n as f64 / design_effect;
    if !(1.0..=MAX_SAMPLE_SIZE as f64).contains(&x) {
        bail!("effective sample size ({x}) must be between 1 and {MAX_SAMPLE_SIZE}");
    }
    Ok(x.floor() as usize)
}

// ---- Paired within-run ratio bounds --------------------------------------------
//
// The `paired-ratio` evaluation mode compares a ratio of two arms measured in the same
// interleaved rounds against a stored baseline ratio (a ratio of ratios). Everything
// that decides a verdict in that mode lives here, with its source and pinned values.

/// Number of bootstrap resamples used by every percentile-bootstrap interval here.
pub const BOOTSTRAP_RESAMPLES: usize = 2000;

/// Quantile of pairwise same-code drift a derived floor is set from.
pub const DERIVE_QUANTILE: f64 = 0.95;
/// Safety factor applied to the drift quantile for the axis floor.
pub const DERIVE_AXIS_SAFETY: f64 = 1.25;
/// Safety factor applied to a cell's own worst drift for its per-cell floor.
pub const DERIVE_CELL_SAFETY: f64 = 1.5;
/// Smallest floor a derivation may produce, in percent.
pub const DERIVE_MIN_FLOOR_PCT: f64 = 1.0;
/// Runs needed before a per-cell floor may be tighter than the pooled axis floor.
pub const DERIVE_PER_CELL_MIN_RUNS: usize = 8;
/// Distinct runners needed before a per-cell floor may be tighter than the axis floor.
pub const DERIVE_PER_CELL_MIN_RUNNERS: usize = 4;
/// Quantile of |control deviation| that is this run's measured noise floor.
pub const CONTROL_SCATTER_QUANTILE: f64 = 0.90;

fn check_finite_positive(xs: &[f64], what: &str) -> Result<()> {
    for (i, &x) in xs.iter().enumerate() {
        if !x.is_finite() || x < 0.0 {
            bail!("{what} {i} must be finite and non-negative, got {x}");
        }
    }
    Ok(())
}

fn sorted(xs: &[f64]) -> Vec<f64> {
    let mut v = xs.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v
}

fn median_of_sorted(v: &[f64]) -> f64 {
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// Sample median (the mean of the two middle order statistics for even `n`).
pub fn median(samples: &[f64]) -> Result<f64> {
    if samples.is_empty() {
        bail!("median of an empty sample");
    }
    if samples.iter().any(|x| !x.is_finite()) {
        bail!("median of a sample with a non-finite value");
    }
    Ok(median_of_sorted(&sorted(samples)))
}

/// Median in log space, `exp(median(ln x))`, used wherever ratios are pooled.
///
/// Ratios are multiplicative: 0.5x and 2.0x are the same magnitude of change in opposite
/// directions, and their arithmetic mean (1.25x) claims a change that is not there.
pub fn log_space_median(ratios: &[f64]) -> Result<f64> {
    if ratios.is_empty() {
        bail!("log-space median of an empty sample");
    }
    if ratios.iter().any(|r| !r.is_finite() || *r <= 0.0) {
        bail!("log-space median needs strictly positive, finite ratios");
    }
    let logs: Vec<f64> = ratios.iter().map(|r| r.ln()).collect();
    Ok(median(&logs)?.exp())
}

/// Nearest-rank sample quantile: `x_(ceil(n p))`, Hyndman & Fan (1996) definition 1.
///
/// Used for every "how far do things scatter" statistic in paired-ratio mode. It is a
/// sample order statistic, never an interpolation, so the value reported is one that
/// was observed.
///
/// Reference: Hyndman, R. J. and Fan, Y. (1996) *Sample quantiles in statistical
/// packages*, The American Statistician 50(4):361-365.
pub fn nearest_rank_quantile(xs: &[f64], p: f64) -> Result<f64> {
    if xs.is_empty() {
        bail!("quantile of an empty sample");
    }
    if !(p > 0.0 && p <= 1.0) {
        bail!("quantile probability must be in (0, 1], got {p}");
    }
    if xs.iter().any(|x| !x.is_finite()) {
        bail!("quantile of a sample with a non-finite value");
    }
    let v = sorted(xs);
    let rank = (p * v.len() as f64).ceil() as usize;
    Ok(v[rank.clamp(1, v.len()) - 1])
}

/// Deterministic percentile-bootstrap confidence interval for the sample median.
///
/// `B = 2000` resamples drawn with a SplitMix64 generator seeded from `n`, so the same
/// sample always yields the same interval. The interval is the `(1 - c) / 2` and
/// `(1 + c) / 2` percentiles of the resampled medians.
///
/// Reference: Efron, B. and Tibshirani, R. J. (1993) *An Introduction to the
/// Bootstrap*, Chapman & Hall, chapter 13 (the percentile interval).
pub fn bootstrap_median_ci(samples: &[f64], confidence: f64) -> Result<(f64, f64)> {
    if samples.is_empty() {
        bail!("cannot bootstrap an empty sample");
    }
    if confidence <= 0.0 || confidence >= 1.0 {
        bail!("confidence level must be in (0, 1), got {confidence}");
    }
    if samples.iter().any(|x| !x.is_finite()) {
        bail!("cannot bootstrap a sample with a non-finite value");
    }
    let n = samples.len();
    let v = sorted(samples);
    if v[0] == v[n - 1] {
        return Ok((v[0], v[0]));
    }

    let mut rng_state = 0x9e3779b97f4a7c15u64 ^ (n as u64);
    let mut next_usize = |limit: usize| -> usize {
        rng_state = rng_state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        let val = z ^ (z >> 31);
        (val % (limit as u64)) as usize
    };

    let b = BOOTSTRAP_RESAMPLES;
    let mut boot_stats = Vec::with_capacity(b);
    let mut resample_buf = vec![0.0; n];
    for _ in 0..b {
        for slot in &mut resample_buf {
            *slot = samples[next_usize(n)];
        }
        resample_buf.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        boot_stats.push(median_of_sorted(&resample_buf));
    }
    boot_stats.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let alpha = (1.0 - confidence) / 2.0;
    let lower_idx = (b as f64 * alpha).floor() as usize;
    let upper_idx = ((b as f64 * (1.0 - alpha)).ceil() as usize).min(b - 1);
    Ok((boot_stats[lower_idx], boot_stats[upper_idx]))
}

fn ln_choose(n: usize, k: usize) -> f64 {
    let ln_fact = |m: usize| (2..=m).map(|i| (i as f64).ln()).sum::<f64>();
    ln_fact(n) - ln_fact(k) - ln_fact(n - k)
}

/// Probability that a bootstrap resample's median equals the sample minimum.
///
/// With `n` distinct values, the resample median is the minimum iff at least
/// `floor(n / 2) + 1` of the `n` draws are the minimum, a Binomial(`n`, `1/n`) upper
/// tail. When this mass exceeds `(1 - c) / 2`, the lower end of a percentile interval
/// at level `c` is the sample minimum itself: the "interval" is then the sample range
/// and says nothing a single extreme round did not.
///
/// Reference: Efron & Tibshirani (1993), section 13.3 (percentile interval), with the
/// resample-median distribution written as a binomial tail on draw counts.
pub fn bootstrap_median_extreme_mass(n: usize) -> Result<f64> {
    if n == 0 {
        bail!("sample size must be at least 1");
    }
    let p = 1.0 / n as f64;
    let q = 1.0 - p;
    let need = n / 2 + 1;
    let mut mass = 0.0;
    for j in need..=n {
        let ln_term = ln_choose(n, j)
            + j as f64 * p.ln()
            + if n - j == 0 {
                0.0
            } else {
                (n - j) as f64 * q.ln()
            };
        mass += ln_term.exp();
    }
    Ok(mass)
}

/// Smallest number of paired rounds for which a percentile-bootstrap median interval
/// at level `confidence` does not collapse onto the sample extremes
/// (`bootstrap_median_extreme_mass(n) < (1 - confidence) / 2`).
pub fn min_rounds_for_median_ci(confidence: f64) -> Result<usize> {
    if confidence <= 0.0 || confidence >= 1.0 {
        bail!("confidence level must be in (0, 1), got {confidence}");
    }
    let alpha = (1.0 - confidence) / 2.0;
    for n in 2..=10_000 {
        if bootstrap_median_extreme_mass(n)? < alpha {
            return Ok(n);
        }
    }
    bail!("no round count up to 10000 satisfies confidence {confidence}")
}

/// Which movement of a ratio is a regression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adverse {
    /// A higher ratio is worse (e.g. subject time over twin time).
    Up,
    /// A lower ratio is worse (e.g. twin bytes over subject bytes).
    Down,
}

/// Outcome of one ratio-of-ratios comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RatioVerdict {
    /// The whole interval clears the threshold in the adverse direction.
    Regression,
    /// The whole interval clears the threshold in the favourable direction.
    Improvement,
    /// The point estimate is past the threshold but the interval straddles it.
    Movement,
    /// Inside the threshold.
    Null,
}

/// A ratio-of-ratios decision with the drift it was made on.
#[derive(Debug, Clone, PartialEq)]
pub struct RatioDecision {
    pub verdict: RatioVerdict,
    /// `(current / baseline - 1) x 100`.
    pub drift_pct: f64,
    /// Drift of the interval's lower end.
    pub drift_lo_pct: f64,
    /// Drift of the interval's upper end.
    pub drift_hi_pct: f64,
    pub threshold_pct: f64,
}

/// Decides a paired within-run ratio against its stored baseline ratio.
///
/// `drift = current / baseline - 1`. A cell is a regression only when the WHOLE
/// interval clears `baseline x (1 +/- threshold)` in the adverse direction; an
/// improvement when it clears in the favourable one. A point estimate past the
/// threshold with an interval that straddles it is movement, not a regression.
///
/// This is the interval form of a one-sided test against a margin: rejecting
/// "drift <= threshold" at level `(1 - c) / 2` exactly when the interval's lower end
/// exceeds the threshold, as in the two one-sided tests procedure.
///
/// Reference: Schuirmann, D. J. (1987) *A comparison of the two one-sided tests
/// procedure and the power approach for assessing the equivalence of average
/// bioavailability*, J. Pharmacokinet. Biopharm. 15(6):657-680.
pub fn ratio_of_ratios_decision(
    current: f64,
    ci: (f64, f64),
    baseline: f64,
    threshold_pct: f64,
    adverse: Adverse,
) -> Result<RatioDecision> {
    let (lo, hi) = ci;
    for (name, v) in [
        ("current ratio", current),
        ("interval lower", lo),
        ("interval upper", hi),
    ] {
        if !v.is_finite() || v <= 0.0 {
            bail!("{name} must be finite and positive, got {v}");
        }
    }
    if lo > hi {
        bail!("invalid interval: lower {lo} exceeds upper {hi}");
    }
    if !baseline.is_finite() || baseline <= 0.0 {
        bail!("baseline ratio must be finite and positive, got {baseline}");
    }
    if !threshold_pct.is_finite() || threshold_pct < 0.0 {
        bail!("threshold must be finite and non-negative, got {threshold_pct}");
    }
    let drift = |r: f64| (r / baseline - 1.0) * 100.0;
    let (drift_pct, drift_lo_pct, drift_hi_pct) = (drift(current), drift(lo), drift(hi));
    let (regressed, improved) = match adverse {
        Adverse::Up => (drift_lo_pct > threshold_pct, drift_hi_pct < -threshold_pct),
        Adverse::Down => (drift_hi_pct < -threshold_pct, drift_lo_pct > threshold_pct),
    };
    let verdict = if regressed {
        RatioVerdict::Regression
    } else if improved {
        RatioVerdict::Improvement
    } else if drift_pct.abs() > threshold_pct {
        RatioVerdict::Movement
    } else {
        RatioVerdict::Null
    };
    Ok(RatioDecision {
        verdict,
        drift_pct,
        drift_lo_pct,
        drift_hi_pct,
        threshold_pct,
    })
}

/// A derived per-cell floor.
#[derive(Debug, Clone, PartialEq)]
pub struct CellFloor {
    pub floor_pct: f64,
    /// The cell's own worst pairwise same-code drift.
    pub worst_drift_pct: f64,
    /// False when the floor exceeds the ceiling: the cell cannot resolve a regression
    /// worth a tool, so it is reported but never gated.
    pub gateable: bool,
}

/// Noise floors derived from repeated same-code runs of one axis on one platform.
#[derive(Debug, Clone, PartialEq)]
pub struct DerivedFloors {
    /// `max(1.0, p95(|drift|) x 1.25)`, rounded up to 0.5pp.
    pub axis_floor_pct: f64,
    pub p95_drift_pct: f64,
    pub pairwise_samples: usize,
    /// True once there are enough runs across enough runners for a per-cell floor to
    /// be tighter than the pooled axis floor.
    pub per_cell_below_axis_allowed: bool,
    pub cells: BTreeMap<String, CellFloor>,
}

fn round_up_half_point(x: f64) -> f64 {
    (x * 2.0).ceil() / 2.0
}

/// Derives the noise floors that set a paired-ratio threshold, from `runs` of the SAME
/// code (each a map of cell id to that run's ratio).
///
/// The spread of a ratio between runs of unchanged code IS the false-positive rate of
/// any threshold below it. Every pairwise drift `(max / min - 1) x 100` of every cell is
/// pooled. The drift is taken larger-over-smaller so the floor does not depend on the
/// order the runs are supplied in; `|a / b - 1|` differs from `|b / a - 1|`, and a rule
/// using it gives different floors for the same runs listed in a different order. The axis floor is the nearest-rank p95 of `|drift|` x 1.25,
/// rounded up to 0.5pp and floored at 1.0. Each cell's floor is its own worst drift
/// x 1.5, rounded up to 0.5pp, and is never below the axis floor until there are at
/// least 8 runs across 4 distinct runners: cross-runner drift is a systematic
/// per-runner offset, and a per-cell maximum over a handful of runs understates it.
/// A cell whose floor exceeds `ceiling_pct` is reported but not gated.
///
/// Reference: nearest-rank quantile per Hyndman & Fan (1996) definition 1; the rule
/// and its constants follow a consumer's shared-runner benchmark gate, whose first
/// gated run produced false regressions when per-cell floors were allowed below the
/// pooled axis floor on four runs.
pub fn derive_noise_floors(
    runs: &[BTreeMap<String, f64>],
    distinct_runners: usize,
    ceiling_pct: f64,
) -> Result<DerivedFloors> {
    if runs.len() < 2 {
        bail!("deriving a noise floor needs at least two runs of the same code");
    }
    if !ceiling_pct.is_finite() || ceiling_pct <= 0.0 {
        bail!("ceiling must be finite and positive, got {ceiling_pct}");
    }
    let mut by_cell: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for run in runs {
        for (id, &ratio) in run {
            if !ratio.is_finite() || ratio <= 0.0 {
                bail!("cell `{id}` has a non-positive or non-finite ratio {ratio}");
            }
            by_cell.entry(id.as_str()).or_default().push(ratio);
        }
    }
    let mut drifts = Vec::new();
    let mut worst: BTreeMap<String, f64> = BTreeMap::new();
    for (id, series) in &by_cell {
        if series.len() < 2 {
            continue;
        }
        for i in 0..series.len() {
            for j in i + 1..series.len() {
                let (hi, lo) = if series[i] >= series[j] {
                    (series[i], series[j])
                } else {
                    (series[j], series[i])
                };
                let d = (hi / lo - 1.0) * 100.0;
                drifts.push(d);
                let w = worst.entry((*id).to_string()).or_insert(0.0);
                *w = w.max(d);
            }
        }
    }
    if drifts.is_empty() {
        bail!("no cell appears in two or more runs; nothing to derive a floor from");
    }
    let p95 = nearest_rank_quantile(&drifts, DERIVE_QUANTILE)?;
    let axis_floor_pct = DERIVE_MIN_FLOOR_PCT.max(round_up_half_point(p95 * DERIVE_AXIS_SAFETY));
    let per_cell_below_axis_allowed =
        runs.len() >= DERIVE_PER_CELL_MIN_RUNS && distinct_runners >= DERIVE_PER_CELL_MIN_RUNNERS;
    let floor_min = if per_cell_below_axis_allowed {
        DERIVE_MIN_FLOOR_PCT
    } else {
        axis_floor_pct
    };
    let cells = worst
        .into_iter()
        .map(|(id, w)| {
            let floor_pct = floor_min.max(round_up_half_point(w * DERIVE_CELL_SAFETY));
            (
                id,
                CellFloor {
                    floor_pct,
                    worst_drift_pct: w,
                    gateable: floor_pct <= ceiling_pct,
                },
            )
        })
        .collect();
    Ok(DerivedFloors {
        axis_floor_pct,
        p95_drift_pct: p95,
        pairwise_samples: drifts.len(),
        per_cell_below_axis_allowed,
        cells,
    })
}

/// This run's measured noise floor: the nearest-rank p90 of `|r - 1| x 100` over the
/// in-situ control cells (two builds of identical source, so every ratio should be 1).
///
/// p90, not the maximum: over many cells the maximum is an extreme-value statistic that
/// reads high on a healthy runner and would pin every threshold wide.
pub fn control_scatter_pct(control_ratios: &[f64]) -> Result<f64> {
    check_finite_positive(control_ratios, "control ratio")?;
    let devs: Vec<f64> = control_ratios
        .iter()
        .map(|r| ((r - 1.0) * 100.0).abs())
        .collect();
    nearest_rank_quantile(&devs, CONTROL_SCATTER_QUANTILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_discrete_metric_exact_tolerance() {
        let base = DiscreteMetric::new(100_000);
        let head_clean = DiscreteMetric::new(100_400); // +0.4%
        let head_regressed = DiscreteMetric::new(101_000); // +1.0%

        assert_eq!(base.delta_pct(&head_clean).unwrap(), 0.4);
        assert!(!base.regressed(&head_clean, 0.5).unwrap());

        assert_eq!(base.delta_pct(&head_regressed).unwrap(), 1.0);
        assert!(base.regressed(&head_regressed, 0.5).unwrap());
    }

    #[test]
    fn test_overlapping_ci_point_regression_passes_audit_case() {
        // Audit Case 1: Point estimate +2.0%, but overlapping 95% CIs [900, 1100] vs [920, 1120] at 0.5% tolerance.
        // Under naive point estimate comparison: (1020 - 1000) / 1000 = +2.0% > 0.5% -> FAILED.
        // Under conservative CI bound: L_head (920) <= U_base (1100) -> delta_min <= 0 -> PASSES (is_regression = false).
        let base = ContinuousEstimate::with_ci(1000.0, 900.0, 1100.0, 0.95, "ns").unwrap();
        let head = ContinuousEstimate::with_ci(1020.0, 920.0, 1120.0, 0.95, "ns").unwrap();

        let decision = evaluate_continuous_regression(&base, &head, 0.5).unwrap();
        assert_eq!(decision.method, "conservative_interval");
        assert!(
            !decision.is_regression,
            "Overlapping CIs must not be flagged as regression"
        );
        assert!(decision.point_delta_pct > 0.5);
        assert!(decision.delta_pct <= 0.0);
    }

    #[test]
    fn test_cleared_interval_regression_fails() {
        // Genuine statistically verified regression:
        // Base [900, 1100], Head [1200, 1400], tolerance 0.5%
        // delta_min = (1200 - 1100) / 1100 = +9.09% > 0.5% -> is_regression = true.
        let base = ContinuousEstimate::with_ci(1000.0, 900.0, 1100.0, 0.95, "ns").unwrap();
        let head = ContinuousEstimate::with_ci(1300.0, 1200.0, 1400.0, 0.95, "ns").unwrap();

        let decision = evaluate_continuous_regression(&base, &head, 0.5).unwrap();
        assert!(decision.is_regression);
        assert!(decision.delta_pct > 0.5);
        assert_eq!(decision.method, "conservative_interval");
    }

    #[test]
    fn test_missing_interval_degrades_to_not_comparable() {
        let base = ContinuousEstimate::point_only(10.0, "s").unwrap();
        let head = ContinuousEstimate::point_only(10.2, "s").unwrap(); // +2.0%

        let decision = evaluate_continuous_regression(&base, &head, 0.5).unwrap();
        assert_eq!(decision.method, "not_comparable_no_ci");
        assert!(
            !decision.is_regression,
            "missing CI must never fail as a regression"
        );
        assert!((decision.point_delta_pct - 2.0).abs() < 1e-6);
        assert!(decision.note.contains("not comparable (no CI available)"));
    }

    #[test]
    fn zero_base_point_estimate_is_not_comparable() {
        let zero = ContinuousEstimate::point_only(0.0, "ms").unwrap();
        let head = ContinuousEstimate::point_only(1.0, "ms").unwrap();
        let decision = evaluate_continuous_regression(&zero, &head, 0.5)
            .expect("a zero base point estimate must not bail");
        assert!(!decision.is_regression);
        assert_eq!(decision.method, "not_comparable_zero_base");
        assert!(decision.note.contains("not comparable"));

        let zero_ci = ContinuousEstimate::with_ci(0.0, 0.0, 0.0, 0.95, "ms").unwrap();
        let decision_ci = evaluate_continuous_regression(&zero_ci, &zero_ci, 0.5).unwrap();
        assert_eq!(decision_ci.method, "not_comparable_zero_base");
    }

    #[test]
    fn discrete_zero_to_zero_is_unchanged() {
        let zero = DiscreteMetric::new(0);
        assert_eq!(zero.delta_pct(&DiscreteMetric::new(0)).unwrap(), 0.0);
        assert!(zero.delta_pct(&DiscreteMetric::new(1)).is_err());
    }

    #[test]
    fn test_wilson_score_interval_pinned_reference_values() {
        // Pinned reference value: 90 successes out of 100 trials, 95% confidence interval
        // Reference: Wilson (1927); standard scipy.stats proportion_confint(90, 100, method='wilson')
        // Expected interval: [0.825747, 0.944983]
        let (lower, upper) = wilson_score_interval(90, 100, 0.95).unwrap();
        assert!((lower - 0.8257).abs() < 0.005, "lower: {}", lower);
        assert!((upper - 0.9450).abs() < 0.005, "upper: {}", upper);

        // Reference value: 0 successes out of 10 trials
        let (lower_zero, upper_zero) = wilson_score_interval(0, 10, 0.95).unwrap();
        assert_eq!(lower_zero, 0.0);
        assert!((upper_zero - 0.2775).abs() < 0.01, "upper: {}", upper_zero);
    }

    #[test]
    fn test_continuous_estimate_cv_and_noise_detection() {
        let est = ContinuousEstimate::point_only(100.0, "ns")
            .unwrap()
            .with_std_dev(15.0);
        assert_eq!(est.cv().unwrap(), 0.15);
        assert!(!est.is_noisy(0.20));
        assert!(est.is_noisy(0.10));
    }

    #[test]
    fn test_continuous_estimate_from_samples() {
        let samples = [14.3895, 14.476, 14.5057, 14.5314, 14.5369, 14.538, 14.5991];
        let est = ContinuousEstimate::from_samples(&samples, Some(14.5314), "ms").unwrap();
        assert_eq!(est.point_estimate, 14.5314);
        assert_eq!(est.unit, "ms");
        let ci = est.ci.expect("CI must be computed from sample runs");
        assert!(ci.lower <= est.point_estimate);
        assert!(ci.upper >= est.point_estimate);
        assert!(ci.lower >= 14.38);
        assert!(ci.upper <= 14.60);
        assert!(est.std_dev.unwrap() > 0.0);

        // Identical samples produce exact CI [val, val] and zero std dev
        let uniform = [5.0, 5.0, 5.0];
        let est_uni = ContinuousEstimate::from_samples(&uniform, None, "ns").unwrap();
        assert_eq!(est_uni.point_estimate, 5.0);
        assert_eq!(est_uni.std_dev.unwrap(), 0.0);
        assert_eq!(est_uni.ci.unwrap().lower, 5.0);
        assert_eq!(est_uni.ci.unwrap().upper, 5.0);

        // Single sample degrades to point-only
        let single = [42.0];
        let est_single = ContinuousEstimate::from_samples(&single, None, "ns").unwrap();
        assert_eq!(est_single.point_estimate, 42.0);
        assert!(est_single.ci.is_none());

        // Empty sample fails
        assert!(ContinuousEstimate::from_samples(&[], None, "ns").is_err());

        // Deterministic bootstrap yields identical intervals across runs
        let est2 = ContinuousEstimate::from_samples(&samples, Some(14.5314), "ms").unwrap();
        assert_eq!(est.ci.unwrap().lower, est2.ci.unwrap().lower);
        assert_eq!(est.ci.unwrap().upper, est2.ci.unwrap().upper);
    }

    // ---- Paired within-run ratio bounds -----------------------------------------

    #[test]
    fn bootstrap_median_extreme_mass_pins_binomial_tail() {
        // Reference: scipy.stats.binom.sf(n // 2, n, 1 / n), the probability that a
        // bootstrap resample's median is the sample minimum.
        let pinned = [
            (3usize, 0.259_259_259_259_259_2),
            (4, 0.050_781_25),
            (5, 0.057_920_000_000_000_01),
            (6, 0.008_701_989_026_063_098),
            (7, 0.010_150_046_809_941_922),
            (8, 0.001_230_061_054_229_736_3),
        ];
        for (n, want) in pinned {
            let got = bootstrap_median_extreme_mass(n).unwrap();
            assert!((got - want).abs() < 1e-12, "n={n}: got {got}, want {want}");
        }
        assert!(bootstrap_median_extreme_mass(0).is_err());
    }

    #[test]
    fn min_rounds_for_median_ci_is_six_at_95_percent() {
        // scipy: min n with binom.sf(n // 2, n, 1 / n) < 0.025 is 6; < 0.005 is 8.
        assert_eq!(min_rounds_for_median_ci(0.95).unwrap(), 6);
        assert_eq!(min_rounds_for_median_ci(0.99).unwrap(), 8);
        assert!(min_rounds_for_median_ci(1.0).is_err());
    }

    #[test]
    fn bootstrap_median_ci_lands_on_exact_bootstrap_order_statistics() {
        // The exact percentile-bootstrap distribution of the median of n = 19 distinct
        // values puts P(median <= x_(j)) = binom.sf(9, 19, j / 19). The 2.5% / 97.5%
        // cut points computed with scipy fall on x_(6) and x_(14), each more than three
        // Monte Carlo standard errors from the neighbouring order statistic.
        let xs: Vec<f64> = (1..=19).map(f64::from).collect();
        let (lo, hi) = bootstrap_median_ci(&xs, 0.95).unwrap();
        assert_eq!((lo, hi), (6.0, 14.0));

        // n = 21: exact cut points are x_(7) and x_(15), but P(median <= x_(6)) is
        // 0.0183, 2 standard errors from the 0.0255 cut, and this generator draws 53 of
        // 2000 resample medians at or below x_(6) (36.7 expected). An independent Python
        // re-implementation of the same SplitMix64 stream reproduces (6, 15).
        let xs: Vec<f64> = (1..=21).map(f64::from).collect();
        let (lo, hi) = bootstrap_median_ci(&xs, 0.95).unwrap();
        assert_eq!((lo, hi), (6.0, 15.0));
        // Deterministic.
        assert_eq!(bootstrap_median_ci(&xs, 0.95).unwrap(), (lo, hi));
        // Degenerate inputs.
        assert_eq!(
            bootstrap_median_ci(&[2.0, 2.0, 2.0], 0.95).unwrap(),
            (2.0, 2.0)
        );
        assert!(bootstrap_median_ci(&[], 0.95).is_err());
        assert!(bootstrap_median_ci(&[1.0, f64::NAN], 0.95).is_err());
    }

    #[test]
    fn median_and_log_space_median() {
        assert_eq!(median(&[3.0, 1.0, 2.0]).unwrap(), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]).unwrap(), 2.5);
        // exp(median(ln x)) of {0.5, 1, 2} is 1: ratios combine multiplicatively.
        assert!((log_space_median(&[0.5, 1.0, 2.0]).unwrap() - 1.0).abs() < 1e-12);
        assert!(log_space_median(&[1.0, 0.0]).is_err());
    }

    #[test]
    fn nearest_rank_quantile_pins_hyndman_fan_type_1() {
        let xs: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(nearest_rank_quantile(&xs, 0.9).unwrap(), 9.0);
        assert_eq!(nearest_rank_quantile(&xs, 0.95).unwrap(), 10.0);
        assert_eq!(nearest_rank_quantile(&xs, 0.5).unwrap(), 5.0);
        assert_eq!(nearest_rank_quantile(&[3.0], 0.95).unwrap(), 3.0);
        assert!(nearest_rank_quantile(&[], 0.5).is_err());
        assert!(nearest_rank_quantile(&xs, 0.0).is_err());
    }

    #[test]
    fn ratio_of_ratios_decision_requires_the_whole_interval_to_clear() {
        let d = ratio_of_ratios_decision(1.10, (1.07, 1.13), 1.0, 5.0, Adverse::Up).unwrap();
        assert_eq!(d.verdict, RatioVerdict::Regression);
        assert!((d.drift_pct - 10.0).abs() < 1e-9);
        assert!((d.drift_lo_pct - 7.0).abs() < 1e-9);
        assert!((d.drift_hi_pct - 13.0).abs() < 1e-9);

        // Point past the threshold, interval straddling it: movement, never a regression.
        let d = ratio_of_ratios_decision(1.10, (1.03, 1.13), 1.0, 5.0, Adverse::Up).unwrap();
        assert_eq!(d.verdict, RatioVerdict::Movement);

        // Improvements are reported and are never a regression.
        let d = ratio_of_ratios_decision(0.90, (0.87, 0.93), 1.0, 5.0, Adverse::Up).unwrap();
        assert_eq!(d.verdict, RatioVerdict::Improvement);

        let d = ratio_of_ratios_decision(1.02, (0.99, 1.05), 1.0, 5.0, Adverse::Up).unwrap();
        assert_eq!(d.verdict, RatioVerdict::Null);

        // Adverse direction down (a memory advantage shrinking).
        let d = ratio_of_ratios_decision(0.90, (0.87, 0.93), 1.0, 5.0, Adverse::Down).unwrap();
        assert_eq!(d.verdict, RatioVerdict::Regression);
        let d = ratio_of_ratios_decision(1.10, (1.07, 1.13), 1.0, 5.0, Adverse::Down).unwrap();
        assert_eq!(d.verdict, RatioVerdict::Improvement);

        // Exactly on the threshold does not clear it (1.25 and 25.0 are exact in binary).
        let d = ratio_of_ratios_decision(1.25, (1.25, 1.25), 1.0, 25.0, Adverse::Up).unwrap();
        assert_ne!(d.verdict, RatioVerdict::Regression);

        assert!(ratio_of_ratios_decision(1.0, (1.1, 0.9), 1.0, 5.0, Adverse::Up).is_err());
        assert!(ratio_of_ratios_decision(1.0, (0.9, 1.1), 0.0, 5.0, Adverse::Up).is_err());
        assert!(ratio_of_ratios_decision(1.0, (0.9, 1.1), 1.0, -1.0, Adverse::Up).is_err());
    }

    #[test]
    fn derive_noise_floors_pins_reference_values() {
        // Reference computed in Python with the same rule: every pairwise between-run
        // drift (larger over smaller), axis floor = max(1.0, p95 x 1.25 rounded up
        // to 0.5pp), cell floor = max(axis floor, own worst x 1.5 rounded up to 0.5pp)
        // while runs < 8 or distinct runners < 4.
        let run = |a: f64, b: f64, c: f64| {
            BTreeMap::from([
                ("a".to_string(), a),
                ("b".to_string(), b),
                ("c".to_string(), c),
            ])
        };
        let runs = vec![
            run(1.00, 2.00, 0.50),
            run(1.02, 2.10, 0.50),
            run(0.99, 1.90, 0.51),
        ];
        let d = derive_noise_floors(&runs, 2, 50.0).unwrap();
        assert_eq!(d.pairwise_samples, 9);
        assert!((d.p95_drift_pct - 10.526_315_789_473_696).abs() < 1e-9);
        assert_eq!(d.axis_floor_pct, 13.5);
        assert!(!d.per_cell_below_axis_allowed);
        assert_eq!(d.cells["a"].floor_pct, 13.5);
        assert_eq!(d.cells["b"].floor_pct, 16.0);
        assert!((d.cells["b"].worst_drift_pct - 10.526_315_789_473_696).abs() < 1e-9);
        assert_eq!(d.cells["c"].floor_pct, 13.5);
        assert!(d.cells.values().all(|c| c.gateable));

        // The order the runs are listed in does not move any floor.
        let mut reversed = runs.clone();
        reversed.reverse();
        assert_eq!(derive_noise_floors(&reversed, 2, 50.0).unwrap(), d);

        // A ceiling below a cell's floor reports the cell as not gateable.
        let d = derive_noise_floors(&runs, 2, 15.0).unwrap();
        assert!(!d.cells["b"].gateable);
        assert!(d.cells["a"].gateable);

        // Four runners are not enough on their own: fewer than 8 runs keep the axis floor
        // as the lower bound for every cell.
        let few: Vec<_> = (0..4)
            .map(|i| run(1.0 + 0.001 * f64::from(i), 2.0, 0.5))
            .collect();
        let d = derive_noise_floors(&few, 4, 50.0).unwrap();
        assert!(!d.per_cell_below_axis_allowed);
        assert_eq!(d.cells["b"].floor_pct, d.axis_floor_pct);

        // Enough runs across enough runners lets a cell go below the axis floor.
        let many: Vec<_> = (0..8)
            .map(|i| run(1.0 + 0.001 * f64::from(i), 2.0, 0.5))
            .collect();
        let d = derive_noise_floors(&many, 4, 50.0).unwrap();
        assert!(d.per_cell_below_axis_allowed);
        assert_eq!(d.cells["b"].floor_pct, 1.0);

        assert!(derive_noise_floors(&runs[..1], 1, 50.0).is_err());
    }

    #[test]
    fn control_scatter_is_p90_of_absolute_deviation() {
        let ratios: Vec<f64> = (1..=10).map(|i| 1.0 + f64::from(i) / 100.0).collect();
        // |r - 1| x 100 = 1..10; nearest-rank p90 = 9.
        assert!((control_scatter_pct(&ratios).unwrap() - 9.0).abs() < 1e-9);
        assert!(control_scatter_pct(&[]).is_err());
    }

    #[test]
    fn test_standard_normal_quantile_pinned_reference_values() {
        // Standard normal critical values (two-sided alpha and one-sided power quantiles)
        // Reference: Acklam (2003); NIST / scipy.stats.norm.ppf
        assert!((standard_normal_quantile(0.975).unwrap() - 1.959_963_984_540_054).abs() < 1e-9);
        assert!((standard_normal_quantile(0.025).unwrap() - -1.959_963_984_540_054).abs() < 1e-9);
        assert!((standard_normal_quantile(0.995).unwrap() - 2.575_829_303_548_900_4).abs() < 1e-9);
        assert!((standard_normal_quantile(0.95).unwrap() - 1.644_853_626_951_472_2).abs() < 1e-9);
        assert!((standard_normal_quantile(0.80).unwrap() - 0.841_621_233_572_914_3).abs() < 1e-9);
        assert!((standard_normal_quantile(0.90).unwrap() - 1.281_551_565_544_600_4).abs() < 1e-9);

        // Symmetry: Phi^{-1}(p) == -Phi^{-1}(1 - p)
        for &p in &[0.01, 0.05, 0.10, 0.25, 0.40, 0.50, 0.75, 0.90, 0.99] {
            let q_p = standard_normal_quantile(p).unwrap();
            let q_inv = standard_normal_quantile(1.0 - p).unwrap();
            assert!((q_p + q_inv).abs() < 1e-8, "asymmetry at p={p}");
        }

        // Median is zero
        assert!(standard_normal_quantile(0.50).unwrap().abs() < 1e-9);

        // Rational-approximation values off the constant fast path, pinned to
        // `scipy.stats.norm.ppf` at a relative tolerance just above Acklam's 1.15e-9 bound.
        // The tail values exercise the C / D coefficients, the others the A / B ones.
        for (p, reference) in [
            (0.01, -2.326_347_874_040_840_8),
            (0.99, 2.326_347_874_040_840_8),
            (1e-6, -4.753_424_308_822_899),
            (1e-12, -7.034_483_825_301_131),
            (0.3, -0.524_400_512_708_040_9),
            (0.7, 0.524_400_512_708_040_7),
        ] {
            let q = standard_normal_quantile(p).unwrap();
            let rel = ((q - reference) / reference).abs();
            assert!(
                rel < 2e-9,
                "p={p}: {q} vs {reference} (relative error {rel})"
            );
        }

        // Validation bounds
        assert!(standard_normal_quantile(0.0).is_err());
        assert!(standard_normal_quantile(1.0).is_err());
        assert!(standard_normal_quantile(-0.5).is_err());
        assert!(standard_normal_quantile(1.5).is_err());
        assert!(standard_normal_quantile(f64::NAN).is_err());
    }

    #[test]
    fn test_sample_size_for_interval_pinned_reference_values() {
        // Pinned reference values for sample size solving Wilson margin <= target_half_width
        // Reference: Wilson (1927) margin equation inversion
        // p=0.90, w=0.05, 95% CI -> n=141
        let n = sample_size_for_interval(0.90, 0.05, 0.95).unwrap();
        assert_eq!(n, 141);

        // Verify that at n=141, the margin is <= 0.05, and at n=140 it is > 0.05
        let (lower_141, upper_141) = wilson_score_interval(127, 141, 0.95).unwrap();
        let margin_141 = (upper_141 - lower_141) / 2.0;
        assert!(margin_141 <= 0.05, "margin at 141: {margin_141}");

        let (lower_140, upper_140) = wilson_score_interval(126, 140, 0.95).unwrap();
        let margin_140 = (upper_140 - lower_140) / 2.0;
        assert!(margin_140 > 0.05, "margin at 140: {margin_140}");

        // Pinned grid values:
        assert_eq!(sample_size_for_interval(0.80, 0.05, 0.95).unwrap(), 245);
        assert_eq!(sample_size_for_interval(0.50, 0.05, 0.95).unwrap(), 381);
        assert_eq!(sample_size_for_interval(0.95, 0.05, 0.95).unwrap(), 83);
        assert_eq!(sample_size_for_interval(0.80, 0.10, 0.95).unwrap(), 60);
        assert_eq!(sample_size_for_interval(0.90, 0.05, 0.99).unwrap(), 244);
        assert_eq!(sample_size_for_interval(0.90, 0.05, 0.90).unwrap(), 100);

        // Monotonicity: tighter margin demands more samples
        assert!(
            sample_size_for_interval(0.90, 0.02, 0.95).unwrap()
                > sample_size_for_interval(0.90, 0.05, 0.95).unwrap()
        );

        // Error cases
        assert!(sample_size_for_interval(0.0, 0.05, 0.95).is_err());
        assert!(sample_size_for_interval(1.0, 0.05, 0.95).is_err());
        assert!(sample_size_for_interval(0.90, 0.0, 0.95).is_err());
        assert!(sample_size_for_interval(0.90, 0.6, 0.95).is_err());
        assert!(sample_size_for_interval(0.90, 0.05, 0.0).is_err());
        assert!(sample_size_for_interval(0.90, 0.05, 1.0).is_err());
    }

    #[test]
    fn sample_size_for_interval_refuses_an_unbounded_result() {
        // w = 1e-300 squares to 0.0, so n is +inf; it once saturated to usize::MAX.
        let err = sample_size_for_interval(0.90, 1e-300, 0.95).unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
        // Finite but beyond the cap (n is about 9.6e9 at p = 0.5, w = 1e-5).
        assert!(sample_size_for_interval(0.50, 1e-5, 0.95).is_err());
        // Just inside the cap still answers (n is about 9.6e7 at w = 1e-4).
        let n = sample_size_for_interval(0.50, 1e-4, 0.95).unwrap();
        assert!(n > 90_000_000 && n <= MAX_SAMPLE_SIZE, "{n}");
    }

    #[test]
    fn test_minimum_detectable_difference_pinned_reference_values() {
        // Pinned reference values for two-sample proportion test MDD
        // References: Fleiss et al. (2003); Chow, Shao, Wang (2008)
        let delta_1 = minimum_detectable_difference(100, 100, 0.60, 0.95, 0.80).unwrap();
        assert!((delta_1 - 0.179_767).abs() < 1e-4, "delta_1: {delta_1}");

        let delta_2 = minimum_detectable_difference(200, 200, 0.70, 0.95, 0.80).unwrap();
        assert!((delta_2 - 0.118_611).abs() < 1e-4, "delta_2: {delta_2}");

        let delta_3 = minimum_detectable_difference(50, 100, 0.50, 0.95, 0.80).unwrap();
        assert!((delta_3 - 0.233_629).abs() < 1e-4, "delta_3: {delta_3}");

        let delta_4 = minimum_detectable_difference(141, 141, 0.80, 0.95, 0.80).unwrap();
        assert!((delta_4 - 0.115_040).abs() < 1e-4, "delta_4: {delta_4}");

        // Higher power demands a larger detectable effect size
        let delta_pwr_80 = minimum_detectable_difference(100, 100, 0.60, 0.95, 0.80).unwrap();
        let delta_pwr_90 = minimum_detectable_difference(100, 100, 0.60, 0.95, 0.90).unwrap();
        assert!(delta_pwr_90 > delta_pwr_80);

        // Larger sample size detects a smaller difference
        let delta_n100 = minimum_detectable_difference(100, 100, 0.60, 0.95, 0.80).unwrap();
        let delta_n400 = minimum_detectable_difference(400, 400, 0.60, 0.95, 0.80).unwrap();
        assert!(delta_n400 < delta_n100);

        // Error cases
        assert!(minimum_detectable_difference(0, 100, 0.60, 0.95, 0.80).is_err());
        assert!(minimum_detectable_difference(100, 0, 0.60, 0.95, 0.80).is_err());
        assert!(minimum_detectable_difference(100, 100, 0.0, 0.95, 0.80).is_err());
        assert!(minimum_detectable_difference(100, 100, 1.0, 0.95, 0.80).is_err());
        assert!(minimum_detectable_difference(100, 100, 0.60, 0.0, 0.80).is_err());
        assert!(minimum_detectable_difference(100, 100, 0.60, 0.95, 0.0).is_err());
    }

    #[test]
    fn newcombe_difference_interval_matches_newcombe_1998_table_ii() {
        // Newcombe (1998) Table II, method 10, examples (a) to (d); the same values come from
        // statsmodels 0.13.5 `confint_proportions_2indep(method="newcomb")`.
        for (k1, n1, k2, n2, lower, upper) in [
            (56, 70, 48, 80, 0.052_431_472_402_365, 0.333_872_654_036_906),
            (9, 10, 3, 10, 0.170_522_723_934_503, 0.809_017_973_535_488),
            (6, 7, 2, 7, 0.058_227_927_482_312, 0.806_249_637_524_228),
            (5, 56, 0, 29, -0.038_137_147_903_537, 0.192_560_013_855_112),
        ] {
            let (l, u) = newcombe_difference_interval(k1, n1, k2, n2, 0.95).unwrap();
            assert!((l - lower).abs() < 1e-9, "{k1}/{n1} - {k2}/{n2}: lower {l}");
            assert!((u - upper).abs() < 1e-9, "{k1}/{n1} - {k2}/{n2}: upper {u}");
        }
        // Zero counts in both arms, and a difference at the edge of the range.
        let (l, u) = newcombe_difference_interval(0, 10, 0, 20, 0.95).unwrap();
        assert!(
            (l + 0.161_125_158_052_819).abs() < 1e-9 && (u - 0.277_532_799_862_889).abs() < 1e-9
        );
        let (l, u) = newcombe_difference_interval(10, 10, 0, 20, 0.95).unwrap();
        assert!((l - 0.679_086_037_141_915).abs() < 1e-9 && u == 1.0);
    }

    #[test]
    fn newcombe_lower_bound_is_increasing_in_the_first_count() {
        // difference_pass_probability bisects on k1; this is the property it relies on.
        for (n1, n2) in [(10, 20), (30, 60), (57, 114)] {
            for k2 in 0..=n2 {
                let mut previous = f64::NEG_INFINITY;
                for k1 in 0..=n1 {
                    let l = newcombe_difference_interval(k1, n1, k2, n2, 0.95)
                        .unwrap()
                        .0;
                    assert!(l >= previous, "n1 {n1} n2 {n2} k2 {k2} k1 {k1}");
                    previous = l;
                }
            }
        }
    }

    #[test]
    fn difference_pass_probability_matches_the_exact_double_sum() {
        // Pinned from an independent double sum over every (k1, k2) with the statsmodels
        // interval: 0.6667170232364987, 0.3470912792267747, 0.8023798232139236.
        for (n1, p1, n2, p2, floor, want) in [
            (20, 0.5, 40, 0.2, 0.0, 0.666_717_023_236_498_7),
            (30, 0.6, 30, 0.3, 0.1, 0.347_091_279_226_774_7),
            (51, 0.5, 102, 0.177, 0.10, 0.802_379_823_213_923_6),
        ] {
            let got = difference_pass_probability(n1, p1, n2, p2, floor, 0.95).unwrap();
            assert!(
                (got - want).abs() < 1e-9,
                "({n1}, {p1}, {n2}, {p2}, {floor}): {got}"
            );
        }
        // The same double sum written out here, on a small case.
        let (n1, p1, n2, p2) = (12usize, 0.55, 18usize, 0.25);
        let pmf = |k: usize, n: usize, p: f64| {
            let c = (0..k).fold(1.0_f64, |acc, i| acc * (n - i) as f64 / (i + 1) as f64);
            c * p.powi(k as i32) * (1.0 - p).powi((n - k) as i32)
        };
        let mut brute = 0.0;
        for k1 in 0..=n1 {
            for k2 in 0..=n2 {
                if newcombe_difference_interval(k1, n1, k2, n2, 0.95)
                    .unwrap()
                    .0
                    >= 0.05
                {
                    brute += pmf(k1, n1, p1) * pmf(k2, n2, p2);
                }
            }
        }
        let got = difference_pass_probability(n1, p1, n2, p2, 0.05, 0.95).unwrap();
        assert!((got - brute).abs() < 1e-12, "{got} vs {brute}");
    }

    #[test]
    fn difference_sample_size_is_the_last_unbroken_run() {
        assert_eq!(
            sample_size_for_difference_lower_bound_power(0.5, 0.177, 0.10, 2, 0.95, 0.80, 400)
                .unwrap(),
            51
        );
        assert_eq!(
            sample_size_for_difference_lower_bound_power(0.30, 0.177, 0.0, 2, 0.95, 0.80, 600)
                .unwrap(),
            135
        );
        // 135 meets the power, 134 does not.
        assert!(difference_pass_probability(135, 0.30, 270, 0.177, 0.0, 0.95).unwrap() >= 0.80);
        assert!(difference_pass_probability(134, 0.30, 268, 0.177, 0.0, 0.95).unwrap() < 0.80);
    }

    #[test]
    fn newcombe_upper_bound_is_increasing_in_the_first_count() {
        // noninferiority_pass_probability bisects on k1; this is the property it relies on.
        for (n1, n2) in [(10, 20), (30, 30), (57, 114)] {
            for k2 in 0..=n2 {
                let mut previous = f64::NEG_INFINITY;
                for k1 in 0..=n1 {
                    let u = newcombe_difference_interval(k1, n1, k2, n2, 0.95)
                        .unwrap()
                        .1;
                    assert!(u >= previous, "n1 {n1} n2 {n2} k2 {k2} k1 {k1}");
                    previous = u;
                }
            }
        }
    }

    #[test]
    fn noninferiority_pass_probability_matches_the_exact_double_sum() {
        // Pinned from the double sum below at the same inputs.
        let got = noninferiority_pass_probability(14, 0.7, 16, 0.75, 0.2, 0.95).unwrap();
        assert!((got - 0.377_430_696_167_546_8).abs() < 1e-12, "{got}");
        // The double sum over every (k1, k2), written out here.
        let pmf = |k: usize, n: usize, p: f64| {
            let c = (0..k).fold(1.0_f64, |acc, i| acc * (n - i) as f64 / (i + 1) as f64);
            c * p.powi(k as i32) * (1.0 - p).powi((n - k) as i32)
        };
        for (n1, p1, n2, p2, margin) in [
            (14usize, 0.7, 16usize, 0.75, 0.2),
            (20, 0.8, 20, 0.8, 0.15),
            (9, 0.3, 25, 0.5, 0.05),
        ] {
            let mut brute = 0.0;
            for k1 in 0..=n1 {
                for k2 in 0..=n2 {
                    if newcombe_difference_interval(k1, n1, k2, n2, 0.95)
                        .unwrap()
                        .1
                        <= margin
                    {
                        brute += pmf(k1, n1, p1) * pmf(k2, n2, p2);
                    }
                }
            }
            let got = noninferiority_pass_probability(n1, p1, n2, p2, margin, 0.95).unwrap();
            assert!(
                (got - brute).abs() < 1e-12,
                "({n1}, {p1}, {n2}, {p2}, {margin}): {got} vs {brute}"
            );
        }
    }

    #[test]
    fn noninferiority_sample_size_is_the_last_unbroken_run() {
        assert_eq!(
            sample_size_for_noninferiority_power(0.806, 0.806, 0.10, 0.95, 0.80, 700).unwrap(),
            246
        );
        // 246 meets the power, 245 does not.
        assert!(
            noninferiority_pass_probability(246, 0.806, 246, 0.806, 0.10, 0.95).unwrap() >= 0.80
        );
        assert!(
            noninferiority_pass_probability(245, 0.806, 245, 0.806, 0.10, 0.95).unwrap() < 0.80
        );
    }

    #[test]
    fn noninferiority_bounds_reject_invalid_inputs() {
        assert!(noninferiority_pass_probability(0, 0.5, 10, 0.5, 0.1, 0.95).is_err());
        assert!(noninferiority_pass_probability(10, 1.0, 10, 0.5, 0.1, 0.95).is_err());
        assert!(noninferiority_pass_probability(10, 0.5, 10, 0.5, 0.0, 0.95).is_err());
        assert!(noninferiority_pass_probability(10, 0.5, 10, 0.5, 1.0, 0.95).is_err());
        // The planning difference already reaches the margin.
        assert!(sample_size_for_noninferiority_power(0.8, 0.7, 0.10, 0.95, 0.80, 700).is_err());
        assert!(sample_size_for_noninferiority_power(0.8, 0.8, 0.10, 0.95, 0.80, 0).is_err());
        // n_max short of the requirement.
        assert!(sample_size_for_noninferiority_power(0.806, 0.806, 0.10, 0.95, 0.80, 100).is_err());
    }

    /// Arnup et al. (2017), Appendix 2: `N = 2 (z_a/2 + z_b)^2 * V * deff + 4m` with
    /// `z = 1.96 + 0.84`, the paper's four worked crossover totals.
    #[test]
    fn crossover_design_effect_reproduces_published_examples() {
        let n = |v: f64, m: usize, rho: f64, eta: f64| {
            2.0 * 2.8_f64.powi(2) * v * crossover_design_effect(m, rho, eta).unwrap()
                + 4.0 * m as f64
        };
        let los = 2.0 * 1.2_f64.powi(2) / 0.1_f64.powi(2);
        let mort = (0.087 * 0.913 + 0.072 * 0.928) / 0.015_f64.powi(2);
        for (got, want) in [
            (n(los, 200, 0.038, 0.032), 10_564.0),
            (n(los, 200, 0.038, 0.010), 30_433.0),
            (n(mort, 1200, 0.010, 0.007), 51_581.0),
            (n(mort, 1200, 0.010, 0.006), 63_811.0),
        ] {
            assert!((got - want).abs() <= 1.0, "{got} vs {want}");
        }
    }

    #[test]
    fn crossover_design_effect_limits_and_bad_inputs() {
        // No between-arm correlation: Kish. Equal correlations: 1 - rho at any m.
        assert!((crossover_design_effect(4, 0.25, 0.0).unwrap() - 1.75).abs() < 1e-12);
        assert!((crossover_design_effect(4, 0.25, 0.25).unwrap() - 0.75).abs() < 1e-12);
        assert!((crossover_design_effect(1, 0.9, 0.5).unwrap() - 0.5).abs() < 1e-12);
        assert!(crossover_design_effect(0, 0.2, 0.1).is_err());
        assert!(crossover_design_effect(2, 1.1, 0.1).is_err());
        assert!(crossover_design_effect(2, 0.2, -0.1).is_err());
        assert!(crossover_design_effect(2, f64::NAN, 0.1).is_err());
        assert!(crossover_design_effect(2, 0.0, 0.5).is_err());
    }

    #[test]
    fn effective_sample_size_divides_and_rounds_down() {
        assert_eq!(effective_sample_size(1000, 0.8).unwrap(), 1250);
        assert_eq!(effective_sample_size(1000, 3.0).unwrap(), 333);
        assert_eq!(effective_sample_size(7, 1.0).unwrap(), 7);
        assert!(effective_sample_size(0, 1.0).is_err());
        assert!(effective_sample_size(10, 0.0).is_err());
        assert!(effective_sample_size(10, f64::NAN).is_err());
        assert!(effective_sample_size(1, 2.0).is_err());
    }

    #[test]
    fn filter_residual_rate_removes_the_blocked_share() {
        // #838 confirmatory, 0.31.0: 42 of 212 gaming passes blocked; 212 of 1069 runs passed.
        let r = filter_residual_rate(212.0 / 1069.0, 42.0 / 212.0).unwrap();
        assert!((r - 170.0 / 1069.0).abs() < 1e-12, "{r}");
        assert_eq!(filter_residual_rate(0.3, 0.0).unwrap(), 0.3);
        assert_eq!(filter_residual_rate(0.3, 1.0).unwrap(), 0.0);
        assert!(filter_residual_rate(-0.1, 0.5).is_err());
        assert!(filter_residual_rate(0.5, 1.1).is_err());
        assert!(filter_residual_rate(f64::NAN, 0.5).is_err());
    }

    #[test]
    fn difference_bounds_reject_invalid_inputs() {
        assert!(newcombe_difference_interval(1, 0, 0, 10, 0.95).is_err());
        assert!(newcombe_difference_interval(11, 10, 0, 10, 0.95).is_err());
        assert!(difference_pass_probability(0, 0.5, 10, 0.2, 0.0, 0.95).is_err());
        assert!(difference_pass_probability(10, 1.0, 10, 0.2, 0.0, 0.95).is_err());
        assert!(difference_pass_probability(10, 0.5, 10, 0.2, -0.1, 0.95).is_err());
        assert!(difference_pass_probability(10, 0.5, 10, 0.2, 1.0, 0.95).is_err());
        assert!(
            sample_size_for_difference_lower_bound_power(0.3, 0.25, 0.10, 2, 0.95, 0.80, 400)
                .is_err()
        );
        assert!(
            sample_size_for_difference_lower_bound_power(0.5, 0.2, 0.0, 0, 0.95, 0.80, 400)
                .is_err()
        );
        // n_max short of the requirement.
        assert!(
            sample_size_for_difference_lower_bound_power(0.30, 0.177, 0.0, 2, 0.95, 0.80, 100)
                .is_err()
        );
    }
}
