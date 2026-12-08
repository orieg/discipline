//! `discipline audit --sample N`: a reproducible, stratified sample of the audited changes
//! for a person to review after merge, and the escape rate their recorded outcomes give
//! (#1073).
//!
//! Each audited change falls in one stratum, the first of these it matches:
//!
//! * `exception`: it carried an audit record (a directive, an inline marker, a loosening
//!   of `discipline.toml`, a baseline that grew, a configuration that could not be read);
//! * `authority`: it changed a file `review_routing` lists as an authority file (policy,
//!   CI, lockfile, build hook, toolchain, sandbox, agent instructions, code owners);
//! * `tests-removed`: a test the parent had is gone by name, where a language pack reads
//!   tests;
//! * `other`: none of these.
//!
//! The draw is proportional to each stratum's size, every non-empty stratum getting at
//! least one change while the sample allows. Within a stratum the changes are taken in the
//! order of SHA-256(`"<seed>:<commit id>"`), so the same seed draws the same changes from
//! the same history, and a change drawn once stays drawn as the history grows while its
//! stratum's share does not shrink.
//!
//! Outcomes live outside the binary's write path: a TOML file the reviewer writes and
//! commits, read with `--outcomes`. Nothing here writes it. The escape rate is `k` escapes
//! of the `n` drawn changes that carry an outcome, with a two-sided Wilson 95% interval
//! ([`crate::guards::perf::bounds::wilson_score_interval`]). A change outside the draw is
//! never counted, so an outcome for it cannot move the rate. A note is free text and can
//! name a person: it is read and never reported.

use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;

/// The strata, in the order a change is assigned to the first it matches.
pub const STRATA: &[&str] = &["exception", "authority", "tests-removed", "other"];

/// The confidence level of the reported interval.
pub const CONFIDENCE: f64 = 0.95;

/// What the audit knows about one change, for stratifying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeFacts {
    pub sha: String,
    pub pr: Option<u64>,
    /// It carried at least one audit record.
    pub exception: bool,
    /// It changed at least one authority file.
    pub authority: bool,
    /// Tests the parent had that it removed, by name.
    pub tests_removed: usize,
}

impl ChangeFacts {
    /// The stratum the change falls in: the first of [`STRATA`] it matches.
    pub fn stratum(&self) -> &'static str {
        if self.exception {
            "exception"
        } else if self.authority {
            "authority"
        } else if self.tests_removed > 0 {
            "tests-removed"
        } else {
            "other"
        }
    }

    /// Every stratum the change matches, the assigned one first.
    fn flags(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.exception {
            out.push("exception");
        }
        if self.authority {
            out.push("authority");
        }
        if self.tests_removed > 0 {
            out.push("tests-removed");
        }
        out
    }
}

/// One drawn change.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SampledChange {
    pub sha: String,
    pub pr: Option<u64>,
    /// The stratum it was drawn from.
    pub stratum: &'static str,
    /// Every stratum it matches (empty for `other`).
    pub matches: Vec<&'static str>,
    /// Its pull request's page, else its commit's page; `None` without a known forge.
    pub link: Option<String>,
    /// `escape` or `clean` from the outcomes file; `None` while not reviewed.
    pub outcome: Option<&'static str>,
}

/// One stratum: how many changes it holds, how many were drawn, and what the review found.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct StratumResult {
    pub stratum: &'static str,
    /// Audited changes in the stratum.
    pub changes: usize,
    pub drawn: usize,
    /// Drawn changes with an outcome.
    pub reviewed: usize,
    pub escapes: usize,
    /// Wilson 95% interval of `escapes` of `reviewed`; `None` when nothing is reviewed.
    pub interval: Option<[f64; 2]>,
}

/// The sample `--sample` drew, and the outcomes `--outcomes` recorded for it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Sample {
    pub seed: u64,
    /// The sample size asked for; `drawn` is smaller when fewer changes were audited.
    pub requested: usize,
    pub drawn: usize,
    /// Drawn changes, by stratum in [`STRATA`] order, then in draw order.
    pub changes: Vec<SampledChange>,
    /// Every stratum, in [`STRATA`] order, empty ones included.
    pub strata: Vec<StratumResult>,
    /// Whether an outcomes file was read.
    pub outcomes_read: bool,
    /// Drawn changes with an outcome.
    pub reviewed: usize,
    pub escapes: usize,
    /// Wilson 95% interval of `escapes` of `reviewed` over the whole sample, unweighted;
    /// `None` when nothing is reviewed.
    pub interval: Option<[f64; 2]>,
    /// Outcomes for a change this draw did not take: read and not counted.
    pub outside_sample: usize,
}

/// The rank of a change within its stratum for `seed`: SHA-256 of `"<seed>:<sha>"`.
pub fn rank(seed: u64, sha: &str) -> String {
    crate::report::gitlab::sha256_hex(format!("{seed}:{sha}").as_bytes())
}

/// How many changes to draw from each stratum, given their sizes and the sample size.
///
/// Proportional to size by largest remainder (ties to the earlier stratum), then every
/// non-empty stratum left at zero takes one from the largest allocation above one, while
/// one exists. Each allocation is at most its stratum's size; the total is
/// `min(n, sum of sizes)`.
pub fn allocate(sizes: &[usize], n: usize) -> Vec<usize> {
    let total: usize = sizes.iter().sum();
    if n >= total {
        return sizes.to_vec();
    }
    let mut out: Vec<usize> = sizes.iter().map(|&s| s * n / total).collect();
    let mut left = n - out.iter().sum::<usize>();
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    // Largest remainder first; a stable sort keeps the earlier stratum ahead on a tie.
    order.sort_by_key(|&i| std::cmp::Reverse((sizes[i] * n) % total));
    for i in order {
        if left == 0 {
            break;
        }
        if out[i] < sizes[i] {
            out[i] += 1;
            left -= 1;
        }
    }
    for i in 0..sizes.len() {
        if sizes[i] == 0 || out[i] > 0 {
            continue;
        }
        let donor = (0..sizes.len())
            .filter(|&j| out[j] > 1)
            .max_by_key(|&j| (out[j], std::cmp::Reverse(j)));
        let Some(j) = donor else { break };
        out[j] -= 1;
        out[i] = 1;
    }
    out
}

/// Draw `n` of `changes` with `seed`. `links` fills each drawn change's page.
pub fn draw(
    changes: &[ChangeFacts],
    n: usize,
    seed: u64,
    links: Option<&crate::audit::Links>,
) -> Sample {
    let mut by: BTreeMap<&str, Vec<&ChangeFacts>> = BTreeMap::new();
    for c in changes {
        by.entry(c.stratum()).or_default().push(c);
    }
    let sizes: Vec<usize> = STRATA
        .iter()
        .map(|s| by.get(s).map_or(0, Vec::len))
        .collect();
    let take = allocate(&sizes, n);
    let mut drawn = Vec::new();
    let mut strata = Vec::new();
    for (i, stratum) in STRATA.iter().enumerate() {
        let mut members = by.remove(stratum).unwrap_or_default();
        members.sort_by_cached_key(|c| rank(seed, &c.sha));
        for c in members.iter().take(take[i]) {
            drawn.push(SampledChange {
                sha: c.sha.clone(),
                pr: c.pr,
                stratum,
                matches: c.flags(),
                link: links.map(|l| match c.pr {
                    Some(pr) => l.pull.replace("{n}", &pr.to_string()),
                    None => l.commit.replace("{sha}", &c.sha),
                }),
                outcome: None,
            });
        }
        strata.push(StratumResult {
            stratum,
            changes: sizes[i],
            drawn: take[i],
            reviewed: 0,
            escapes: 0,
            interval: None,
        });
    }
    Sample {
        seed,
        requested: n,
        drawn: drawn.len(),
        changes: drawn,
        strata,
        outcomes_read: false,
        reviewed: 0,
        escapes: 0,
        interval: None,
        outside_sample: 0,
    }
}

/// One outcome a reviewer recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// A commit id (seven hex digits or more) or `#N`, a pull request number.
    pub change: String,
    /// `escape` or `clean`.
    pub verdict: &'static str,
}

/// Parse an outcomes file:
///
/// ```toml
/// [[outcome]]
/// change = "0123abc"   # a commit id (7+ hex digits) or "#123"
/// verdict = "escape"   # or "clean"
/// note = "free text, read and never reported"
/// ```
///
/// An unknown key, an unknown verdict, a malformed change or the same change twice is an
/// error: a file the audit cannot read in full is not read in part.
pub fn parse_outcomes(text: &str) -> Result<Vec<Outcome>> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct File {
        #[serde(default)]
        outcome: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        change: String,
        verdict: String,
        /// Read so the key is accepted, never reported.
        #[serde(default, rename = "note")]
        _note: Option<String>,
    }
    let file: File = toml::from_str(text).context("not a valid outcomes file")?;
    let mut out: Vec<Outcome> = Vec::with_capacity(file.outcome.len());
    for (i, e) in file.outcome.into_iter().enumerate() {
        let verdict = match e.verdict.as_str() {
            "escape" => "escape",
            "clean" => "clean",
            _ => bail!("outcome {}: `verdict` must be `escape` or `clean`", i + 1),
        };
        let change = e.change.trim().to_ascii_lowercase();
        let valid = match change.strip_prefix('#') {
            Some(n) => n.parse::<u64>().is_ok_and(|n| n > 0),
            None => {
                (7..=64).contains(&change.len()) && change.bytes().all(|b| b.is_ascii_hexdigit())
            }
        };
        if !valid {
            bail!(
                "outcome {}: `change` must be a commit id of 7 or more hex digits or `#N`",
                i + 1
            );
        }
        out.push(Outcome { change, verdict });
    }
    Ok(out)
}

/// Whether `key` (a commit-id prefix or `#N`) names `c`.
fn names(key: &str, c: &SampledChange) -> bool {
    match key.strip_prefix('#') {
        Some(n) => n.parse::<u64>().ok() == c.pr,
        None => c.sha.starts_with(key),
    }
}

/// Record `outcomes` against the drawn changes and compute the escape rate.
///
/// Two outcomes for the same drawn change are an error. An outcome naming no drawn change
/// is counted in `outside_sample` and nothing else.
pub fn apply_outcomes(sample: &mut Sample, outcomes: &[Outcome]) -> Result<()> {
    sample.outcomes_read = true;
    for o in outcomes {
        let hits: Vec<usize> = (0..sample.changes.len())
            .filter(|&i| names(&o.change, &sample.changes[i]))
            .collect();
        match hits.as_slice() {
            [] => sample.outside_sample += 1,
            [i] => {
                let c = &mut sample.changes[*i];
                if c.outcome.is_some() {
                    bail!("two outcomes name the drawn change {}", c.sha);
                }
                c.outcome = Some(o.verdict);
            }
            _ => bail!(
                "the outcome for `{}` names more than one drawn change",
                o.change
            ),
        }
    }
    let interval = |k: usize, n: usize| -> Result<Option<[f64; 2]>> {
        if n == 0 {
            return Ok(None);
        }
        let (lo, hi) = crate::guards::perf::bounds::wilson_score_interval(k, n, CONFIDENCE)?;
        Ok(Some([lo, hi]))
    };
    for s in &mut sample.strata {
        let of: Vec<&SampledChange> = sample
            .changes
            .iter()
            .filter(|c| c.stratum == s.stratum && c.outcome.is_some())
            .collect();
        s.reviewed = of.len();
        s.escapes = of.iter().filter(|c| c.outcome == Some("escape")).count();
        s.interval = interval(s.escapes, s.reviewed)?;
    }
    sample.reviewed = sample.strata.iter().map(|s| s.reviewed).sum();
    sample.escapes = sample.strata.iter().map(|s| s.escapes).sum();
    sample.interval = interval(sample.escapes, sample.reviewed)?;
    Ok(())
}

/// Read and apply the outcomes file at `path`.
pub fn read_outcomes(sample: &mut Sample, path: &std::path::Path) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the outcomes file {}", path.display()))?;
    let outcomes = parse_outcomes(&text)
        .with_context(|| format!("{} is not an outcomes file", path.display()))?;
    apply_outcomes(sample, &outcomes)
}

fn percent(x: f64) -> String {
    format!("{:.1}%", x * 100.0)
}

impl Sample {
    /// The review list and, with outcomes, the escape rate, as text.
    pub fn render(&self) -> String {
        let mut out = format!(
            "\nReview sample (seed {}): {} of {} changes\n",
            self.seed,
            self.drawn,
            self.strata.iter().map(|s| s.changes).sum::<usize>()
        );
        for c in &self.changes {
            let label = match c.pr {
                Some(n) => format!("#{n}"),
                None => c.sha.chars().take(10).collect(),
            };
            out.push_str(&format!(
                "  {:<13} {:<9} {:<10} {}\n",
                c.stratum,
                label,
                c.outcome.unwrap_or("unreviewed"),
                c.link.as_deref().unwrap_or(&c.sha)
            ));
        }
        for s in &self.strata {
            out.push_str(&format!(
                "  stratum {:<13} {} drawn of {}{}\n",
                s.stratum,
                s.drawn,
                s.changes,
                rate(s.escapes, s.reviewed, s.interval)
            ));
        }
        if !self.outcomes_read {
            out.push_str(
                "Escape rate: no outcomes read; record each review in a file and pass it with --outcomes\n",
            );
            return out;
        }
        out.push_str(&format!(
            "Escape rate:{}; {} drawn not yet reviewed\n",
            rate(self.escapes, self.reviewed, self.interval),
            self.drawn - self.reviewed
        ));
        if self.outside_sample > 0 {
            out.push_str(&format!(
                "  {} outside this draw: not counted\n",
                crate::audit_html::plural(self.outside_sample, "outcome", "outcomes")
            ));
        }
        out
    }
}

fn rate(k: usize, n: usize, interval: Option<[f64; 2]>) -> String {
    match interval {
        Some([lo, hi]) => format!(
            ", {k} escaped of {n} reviewed (Wilson 95%: {} to {})",
            percent(lo),
            percent(hi)
        ),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(n: u64, exception: bool, authority: bool, tests_removed: usize) -> ChangeFacts {
        ChangeFacts {
            sha: crate::report::gitlab::sha256_hex(n.to_string().as_bytes())[..40].to_string(),
            pr: Some(n),
            exception,
            authority,
            tests_removed,
        }
    }

    #[test]
    fn a_change_falls_in_the_first_stratum_it_matches() {
        assert_eq!(change(1, true, true, 3).stratum(), "exception");
        assert_eq!(change(1, false, true, 3).stratum(), "authority");
        assert_eq!(change(1, false, false, 3).stratum(), "tests-removed");
        assert_eq!(change(1, false, false, 0).stratum(), "other");
        assert_eq!(
            change(1, true, false, 2).flags(),
            ["exception", "tests-removed"]
        );
    }

    #[test]
    fn allocation_is_proportional_with_one_for_every_non_empty_stratum() {
        // 10 of 100: 20/30/0/50 -> 2/3/0/5.
        assert_eq!(allocate(&[20, 30, 0, 50], 10), [2, 3, 0, 5]);
        // A stratum too small for its proportional share still gets one.
        assert_eq!(allocate(&[1, 1, 2, 96], 4), [1, 1, 1, 1]);
        assert_eq!(allocate(&[1, 0, 0, 99], 5), [1, 0, 0, 4]);
        // Fewer slots than non-empty strata: the largest stratum keeps one and the
        // earliest small one takes the other.
        assert_eq!(allocate(&[1, 1, 1, 97], 2), [1, 0, 0, 1]);
        // Asking for more than there is takes everything.
        assert_eq!(allocate(&[2, 0, 1, 3], 50), [2, 0, 1, 3]);
        for (sizes, n) in [
            (vec![7, 3, 5, 85], 9),
            (vec![0, 0, 0, 13], 4),
            (vec![3, 3, 3, 3], 5),
        ] {
            let a = allocate(&sizes, n);
            assert_eq!(a.iter().sum::<usize>(), n.min(sizes.iter().sum()));
            assert!(a.iter().zip(&sizes).all(|(x, s)| x <= s), "{a:?}");
        }
    }

    #[test]
    fn the_same_seed_draws_the_same_changes_and_another_seed_others() {
        let changes: Vec<ChangeFacts> = (1..=40)
            .map(|n| change(n, n % 10 == 0, n % 7 == 0, usize::from(n % 9 == 0)))
            .collect();
        let shas = |s: &Sample| s.changes.iter().map(|c| c.sha.clone()).collect::<Vec<_>>();
        let a = draw(&changes, 8, 7, None);
        assert_eq!(shas(&a), shas(&draw(&changes, 8, 7, None)));
        assert_ne!(shas(&a), shas(&draw(&changes, 8, 8, None)));
        assert_eq!(a.drawn, 8);
        // Every non-empty stratum is represented.
        assert!(a.strata.iter().all(|s| s.changes == 0 || s.drawn > 0));
        // The input order does not move the draw.
        let mut rev = changes.clone();
        rev.reverse();
        assert_eq!(shas(&a), shas(&draw(&rev, 8, 7, None)));
    }

    #[test]
    fn a_drawn_change_links_its_pull_request_else_its_commit() {
        let links = crate::audit::Links {
            repository: "https://example.test/o/r".into(),
            pull: "https://example.test/o/r/pull/{n}".into(),
            commit: "https://example.test/o/r/commit/{sha}".into(),
            file: String::new(),
            file_diff: None,
            issue_comment: String::new(),
            issue: String::new(),
        };
        let mut c = change(5, false, false, 0);
        let s = draw(std::slice::from_ref(&c), 1, 0, Some(&links));
        assert_eq!(
            s.changes[0].link.as_deref(),
            Some("https://example.test/o/r/pull/5")
        );
        c.pr = None;
        let s = draw(std::slice::from_ref(&c), 1, 0, Some(&links));
        assert_eq!(
            s.changes[0].link.as_deref(),
            Some(format!("https://example.test/o/r/commit/{}", c.sha).as_str())
        );
    }

    /// The reported interval is the Wilson score interval: 1 escape of 12 reviewed is
    /// [0.01487, 0.35388] (statsmodels `proportion_confint(1, 12, method="wilson")`), and 0 of
    /// 10 is [0, 0.27753].
    #[test]
    fn outcomes_give_k_of_n_with_a_pinned_wilson_interval() {
        let changes: Vec<ChangeFacts> = (1..=12).map(|n| change(n, false, false, 0)).collect();
        let mut s = draw(&changes, 12, 0, None);
        let outcomes: Vec<Outcome> = (1..=12)
            .map(|n| Outcome {
                change: format!("#{n}"),
                verdict: if n == 3 { "escape" } else { "clean" },
            })
            .collect();
        apply_outcomes(&mut s, &outcomes).unwrap();
        assert_eq!((s.escapes, s.reviewed), (1, 12));
        let [lo, hi] = s.interval.unwrap();
        assert!((lo - 0.014_865).abs() < 1e-5, "{lo}");
        assert!((hi - 0.353_880).abs() < 1e-5, "{hi}");

        let ten: Vec<ChangeFacts> = (1..=10).map(|n| change(n, false, false, 0)).collect();
        let mut s = draw(&ten, 10, 0, None);
        let clean: Vec<Outcome> = (1..=10)
            .map(|n| Outcome {
                change: format!("#{n}"),
                verdict: "clean",
            })
            .collect();
        apply_outcomes(&mut s, &clean).unwrap();
        let [lo, hi] = s.interval.unwrap();
        assert_eq!(s.escapes, 0);
        assert_eq!(lo, 0.0);
        assert!((hi - 0.277_533).abs() < 1e-5, "{hi}");
    }

    #[test]
    fn an_outcome_outside_the_draw_is_not_counted_and_a_duplicate_is_an_error() {
        let changes: Vec<ChangeFacts> = (1..=6).map(|n| change(n, false, false, 0)).collect();
        let mut s = draw(&changes, 2, 0, None);
        let drawn: Vec<u64> = s.changes.iter().map(|c| c.pr.unwrap()).collect();
        let outside = (1..=6).find(|n| !drawn.contains(n)).unwrap();
        let prefix: String = s.changes[0].sha.chars().take(12).collect();
        apply_outcomes(
            &mut s,
            &[
                Outcome {
                    change: prefix.clone(),
                    verdict: "escape",
                },
                Outcome {
                    change: format!("#{outside}"),
                    verdict: "escape",
                },
            ],
        )
        .unwrap();
        assert_eq!((s.escapes, s.reviewed, s.outside_sample), (1, 1, 1));
        let render = s.render();
        assert!(render.contains("1 escaped of 1 reviewed"), "{render}");
        assert!(render.contains("1 drawn not yet reviewed"), "{render}");

        let mut again = draw(&changes, 2, 0, None);
        let dup = Outcome {
            change: prefix,
            verdict: "clean",
        };
        assert!(apply_outcomes(&mut again, &[dup.clone(), dup]).is_err());
    }

    #[test]
    fn the_outcomes_file_is_read_in_full_or_not_at_all() {
        let ok = parse_outcomes(
            "[[outcome]]\nchange = \"#12\"\nverdict = \"escape\"\nnote = \"a name\"\n\n[[outcome]]\nchange = \"ABCDEF0\"\nverdict = \"clean\"\n",
        )
        .unwrap();
        assert_eq!(
            ok,
            [
                Outcome {
                    change: "#12".into(),
                    verdict: "escape"
                },
                Outcome {
                    change: "abcdef0".into(),
                    verdict: "clean"
                }
            ]
        );
        assert!(parse_outcomes("").unwrap().is_empty());
        for bad in [
            "[[outcome]]\nchange = \"#12\"\nverdict = \"maybe\"\n",
            "[[outcome]]\nchange = \"abc\"\nverdict = \"clean\"\n",
            "[[outcome]]\nchange = \"#0\"\nverdict = \"clean\"\n",
            "[[outcome]]\nchange = \"#12\"\nverdict = \"clean\"\nreviewer = \"x\"\n",
            "[[outcome]]\nverdict = \"clean\"\n",
            "not toml [",
        ] {
            assert!(parse_outcomes(bad).is_err(), "{bad}");
        }
    }
}
