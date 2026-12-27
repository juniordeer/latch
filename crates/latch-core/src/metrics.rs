//! Statistics, word error rate and human-readable size formatting used by the
//! benchmark runner and the speech benchmark.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimingSummary {
    pub n: usize,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub min_ms: f64,
    pub max_ms: f64,
}

/// Conventional median (average of the two middle samples for even n).
pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    Some(if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    })
}

/// Nearest-rank percentile. `p` is in (0, 100]. For n=20, p95 is the 19th
/// smallest sample (rank = ceil(0.95 * 20) = 19).
pub fn percentile_nearest_rank(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() || !(0.0..=100.0).contains(&p) {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    if p == 0.0 {
        return sorted.first().copied();
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted
        .get(rank.saturating_sub(1).min(sorted.len() - 1))
        .copied()
}

pub fn summarize_ms(values: &[f64]) -> Option<TimingSummary> {
    if values.is_empty() {
        return None;
    }
    let min_ms = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max_ms = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some(TimingSummary {
        n: values.len(),
        median_ms: median(values)?,
        p95_ms: percentile_nearest_rank(values, 95.0)?,
        min_ms,
        max_ms,
    })
}

pub fn ratio(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        numerator as f64 / denominator as f64
    }
}

/// Lowercase alphanumeric tokens; punctuation is ignored.
pub fn wer_tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(|token| token.trim_matches('\'').to_string())
        .filter(|token| !token.is_empty())
        .collect()
}

/// Word error rate as `(substitutions + deletions + insertions) / reference
/// words`, using Levenshtein distance over normalized word tokens.
pub fn word_error_rate(reference: &str, hypothesis: &str) -> f64 {
    let r = wer_tokens(reference);
    let h = wer_tokens(hypothesis);
    if r.is_empty() {
        return if h.is_empty() { 0.0 } else { 1.0 };
    }
    let dist = levenshtein(&r, &h);
    dist as f64 / r.len() as f64
}

fn levenshtein(a: &[String], b: &[String]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, aw) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, bw) in b.iter().enumerate() {
            let cost = usize::from(aw != bw);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * MIB;
    if bytes as f64 >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else if bytes as f64 >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_even_and_odd() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn p95_uses_nearest_rank() {
        let values: Vec<f64> = (1..=20).map(|v| v as f64).collect();
        assert_eq!(percentile_nearest_rank(&values, 50.0), Some(10.0));
        assert_eq!(percentile_nearest_rank(&values, 95.0), Some(19.0));
        assert_eq!(percentile_nearest_rank(&values, 100.0), Some(20.0));
        assert_eq!(percentile_nearest_rank(&[], 95.0), None);
    }

    #[test]
    fn summary_has_expected_fields() {
        let s = summarize_ms(&[100.0, 300.0, 200.0, 400.0]).unwrap();
        assert_eq!(s.n, 4);
        assert_eq!(s.median_ms, 250.0);
        assert_eq!(s.p95_ms, 400.0);
        assert_eq!(s.min_ms, 100.0);
        assert_eq!(s.max_ms, 400.0);
    }

    #[test]
    fn wer_basics() {
        assert_eq!(
            word_error_rate("click Save Draft", "Click save draft."),
            0.0
        );
        assert!((word_error_rate("click Save Draft", "click save") - 1.0 / 3.0).abs() < 1e-9);
        assert!((word_error_rate("scroll down four", "scroll down for") - 1.0 / 3.0).abs() < 1e-9);
        assert!((word_error_rate("click Save", "click Save now") - 0.5).abs() < 1e-9);
        assert_eq!(word_error_rate("", ""), 0.0);
        assert_eq!(word_error_rate("", "extra"), 1.0);
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GiB");
    }
}
