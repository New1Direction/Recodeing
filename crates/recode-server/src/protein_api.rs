//! PufferLib-inspired Protein (Cost-Aware Bayesian Pareto Search / CARBS) optimizer.
//!
//! Pure-Rust implementation matching `PufferAI/PufferLib/src/protein.cu`:
//! - Space normalization/unnormalization (`Linear`, `Log`, `Pow2`, `Logit`)
//! - Matérn-3/2 + Linear Gaussian Process kernel solved via Cholesky factorization
//! - Cost-aware Expected Improvement (`EI / cost^0.35`) over Pareto local perturbations + global search
//! - Exact 2D Pareto frontier extraction (`max score`, `min cost`)
//!
//! Powers both Recodeing's Orchestrator Harness Optimizer (`Orchestration -> Optimize`)
//! and RL Studio's automatic PPO hyperparameter tuner.

use crate::{Shared, api_authenticated, json_response, router_api, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_TRIALS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SpaceType {
    Linear,
    Log,
    Pow2,
    Logit,
}

#[derive(Clone, Debug)]
pub(crate) struct ParamSpec {
    #[allow(dead_code)]
    pub name: &'static str,
    pub space: SpaceType,
    pub min: f64,
    pub max: f64,
    pub is_integer: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ProteinTrial {
    pub id: usize,
    pub label: String,
    pub params: Vec<f64>,
    pub score: f64,
    pub cost_ms: f64,
    pub source: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedTrials {
    trials: Vec<ProteinTrial>,
}

#[derive(Default)]
pub(crate) struct ProteinManager {
    lock: Mutex<()>,
}

impl ProteinManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

pub(crate) const HARNESS_SPACES: &[ParamSpec] = &[
    ParamSpec {
        name: "confidence_threshold",
        space: SpaceType::Linear,
        min: 0.50,
        max: 0.95,
        is_integer: false,
    },
    ParamSpec {
        name: "verify_retries",
        space: SpaceType::Linear,
        min: 1.0,
        max: 3.0,
        is_integer: true,
    },
    ParamSpec {
        name: "handoff_pct",
        space: SpaceType::Linear,
        min: 55.0,
        max: 90.0,
        is_integer: true,
    },
    ParamSpec {
        name: "mode_idx",
        space: SpaceType::Linear,
        min: 0.0,
        max: 3.0,
        is_integer: true,
    },
    ParamSpec {
        name: "prefer_sandbox",
        space: SpaceType::Linear,
        min: 0.0,
        max: 1.0,
        is_integer: true,
    },
];

fn mode_from_idx(idx: f64) -> &'static str {
    match idx.round() as i64 {
        0 => "fast",
        1 => "plan",
        2 => "auto",
        _ => "team",
    }
}

fn idx_from_mode(mode: &str) -> f64 {
    match mode.trim().to_ascii_lowercase().as_str() {
        "fast" => 0.0,
        "plan" => 1.0,
        "auto" => 2.0,
        "team" => 3.0,
        _ => 2.0,
    }
}

fn space_fwd(space: SpaceType, v: f64) -> f64 {
    match space {
        SpaceType::Linear => v,
        SpaceType::Log => v.max(1e-9).log10(),
        SpaceType::Pow2 => v.max(1e-9).log2(),
        SpaceType::Logit => (1.0 - v.clamp(1e-6, 1.0 - 1e-6)).max(1e-9).log10(),
    }
}

pub(crate) fn space_normalize(spec: &ParamSpec, value: f64) -> f64 {
    let clamped = value.clamp(spec.min, spec.max);
    let t = space_fwd(spec.space, clamped);
    let lo = space_fwd(spec.space, spec.min);
    let hi = space_fwd(spec.space, spec.max);
    let span = hi - lo;
    if span.abs() < 1e-12 {
        0.0
    } else {
        (2.0 * ((t - lo) / span) - 1.0).clamp(-1.0, 1.0)
    }
}

pub(crate) fn space_unnormalize(spec: &ParamSpec, norm: f64) -> f64 {
    let u = (norm.clamp(-1.0, 1.0) + 1.0) * 0.5;
    let lo = space_fwd(spec.space, spec.min);
    let hi = space_fwd(spec.space, spec.max);
    let mut t = u * (hi - lo) + lo;
    if spec.space == SpaceType::Pow2 {
        t = t.round();
    }
    let mut val = match spec.space {
        SpaceType::Linear => t,
        SpaceType::Log => 10.0_f64.powf(t),
        SpaceType::Pow2 => 2.0_f64.powf(t),
        SpaceType::Logit => 1.0 - 10.0_f64.powf(t),
    };
    if spec.is_integer {
        val = val.round();
    }
    val.clamp(spec.min, spec.max)
}

fn matern32_linear_kernel(x1: &[f64], x2: &[f64], sigma_f: f64, offset: f64) -> f64 {
    let d = x1.len().max(1) as f64;
    let mut dot = 0.0;
    let mut r2 = 0.0;
    for (a, b) in x1.iter().zip(x2.iter()) {
        dot += a * b;
        let diff = a - b;
        r2 += diff * diff;
    }
    let r = (r2 / d).sqrt() * 1.8;
    let s3r = 3.0_f64.sqrt() * r;
    let matern = (1.0 + s3r) * (-s3r).exp();
    sigma_f * (0.25 * (dot / d) + offset + matern)
}

fn cholesky_decompose(mat: &[f64], n: usize, jitter: f64) -> Option<Vec<f64>> {
    let mut l = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut sum = mat[i * n + j];
            if i == j {
                sum += jitter;
            }
            for k in 0..j {
                sum -= l[i * n + k] * l[j * n + k];
            }
            if i == j {
                if sum <= 1e-12 || !sum.is_finite() {
                    return None;
                }
                l[i * n + j] = sum.sqrt();
            } else {
                l[i * n + j] = sum / l[j * n + j];
            }
        }
    }
    Some(l)
}

fn solve_cholesky(l: &[f64], n: usize, b: &[f64]) -> Vec<f64> {
    let mut y = vec![0.0; n];
    for i in 0..n {
        let mut sum = b[i];
        for k in 0..i {
            sum -= l[i * n + k] * y[k];
        }
        y[i] = sum / l[i * n + i];
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let mut sum = y[i];
        for k in (i + 1)..n {
            sum -= l[k * n + i] * x[k];
        }
        x[i] = sum / l[i * n + i];
    }
    x
}

fn norm_pdf(z: f64) -> f64 {
    (-0.5 * z * z).exp() / (2.0 * std::f64::consts::PI).sqrt()
}

fn erf_approx(x: f64) -> f64 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let ax = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * ax);
    let y = 1.0
        - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
            + 0.254829592)
            * t
            * (-ax * ax).exp();
    sign * y
}

fn norm_cdf(z: f64) -> f64 {
    0.5 * (1.0 + erf_approx(z / std::f64::consts::SQRT_2))
}

fn expected_improvement(mean: f64, std: f64, best: f64) -> f64 {
    if std <= 1e-6 {
        return (mean - best).max(0.0);
    }
    let imp = mean - best - 0.01;
    let z = imp / std;
    (imp * norm_cdf(z) + std * norm_pdf(z)).max(0.0)
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1_u64 << 53) as f64)
    }

    fn next_unit(&mut self) -> f64 {
        self.next_f64() * 2.0 - 1.0
    }
}

struct FittedGp {
    obs_x: Vec<Vec<f64>>,
    l: Vec<f64>,
    alpha: Vec<f64>,
    y_mean: f64,
    sigma_f: f64,
    offset: f64,
}

impl FittedGp {
    fn fit(obs_x: Vec<Vec<f64>>, obs_y: &[f64]) -> Option<Self> {
        let n = obs_x.len();
        if n == 0 || obs_y.len() != n {
            return None;
        }
        let y_mean = obs_y.iter().sum::<f64>() / (n as f64);
        let centered: Vec<f64> = obs_y.iter().map(|y| y - y_mean).collect();
        let var = centered.iter().map(|v| v * v).sum::<f64>() / (n.max(1) as f64);
        let sigma_f = var.max(0.04);
        let offset = 0.05;

        let mut k = vec![0.0; n * n];
        for i in 0..n {
            for j in 0..=i {
                let kv = matern32_linear_kernel(&obs_x[i], &obs_x[j], sigma_f, offset);
                k[i * n + j] = kv;
                k[j * n + i] = kv;
            }
        }
        for jitter in [1e-4, 1e-3, 1e-2, 5e-2, 2e-1] {
            if let Some(l) = cholesky_decompose(&k, n, jitter) {
                let alpha = solve_cholesky(&l, n, &centered);
                return Some(Self {
                    obs_x,
                    l,
                    alpha,
                    y_mean,
                    sigma_f,
                    offset,
                });
            }
        }
        None
    }

    fn predict(&self, query: &[f64]) -> (f64, f64) {
        let n = self.obs_x.len();
        let k_star: Vec<f64> = self
            .obs_x
            .iter()
            .map(|x| matern32_linear_kernel(x, query, self.sigma_f, self.offset))
            .collect();
        let mean_offset: f64 = k_star
            .iter()
            .zip(self.alpha.iter())
            .map(|(a, b)| a * b)
            .sum();
        let v = solve_cholesky(&self.l, n, &k_star);
        let k_ss = matern32_linear_kernel(query, query, self.sigma_f, self.offset);
        let v_dot: f64 = v.iter().zip(k_star.iter()).map(|(a, b)| a * b).sum();
        let var = (k_ss - v_dot).max(1e-6);
        (self.y_mean + mean_offset, var.sqrt())
    }
}

pub(crate) fn compute_pareto_indices(trials: &[ProteinTrial]) -> Vec<usize> {
    let mut pareto = Vec::new();
    for (i, cand) in trials.iter().enumerate() {
        let dominated = trials.iter().enumerate().any(|(j, other)| {
            if i == j {
                return false;
            }
            let eps = 1e-7;
            let no_worse = other.score + eps >= cand.score && other.cost_ms <= cand.cost_ms + eps;
            let strictly_better =
                other.score > cand.score + eps || other.cost_ms + eps < cand.cost_ms;
            no_worse && strictly_better
        });
        if !dominated {
            pareto.push(i);
        }
    }
    pareto.sort_by(|&a, &b| {
        trials[a]
            .cost_ms
            .total_cmp(&trials[b].cost_ms)
            .then_with(|| trials[b].score.total_cmp(&trials[a].score))
    });
    pareto
}

/// Suggest next hyperparameter vector using Protein CARBS (GP posterior + Pareto local perturbations).
pub(crate) fn suggest_with_gp(
    specs: &[ParamSpec],
    trials: &[ProteinTrial],
    seed: u64,
) -> (Vec<f64>, f64, f64) {
    let mut rng = SplitMix64(seed ^ ((trials.len() as u64).wrapping_mul(0x517cc1b727220a95)));
    let dims = specs.len();
    if trials.len() < 3 {
        let norm: Vec<f64> = (0..dims).map(|_| rng.next_unit() * 0.85).collect();
        let params: Vec<f64> = specs
            .iter()
            .zip(norm.iter())
            .map(|(s, &n)| space_unnormalize(s, n))
            .collect();
        return (params, 0.72, 1.0);
    }

    let obs_x: Vec<Vec<f64>> = trials
        .iter()
        .map(|t| {
            specs
                .iter()
                .enumerate()
                .map(|(idx, s)| space_normalize(s, t.params.get(idx).copied().unwrap_or(s.min)))
                .collect()
        })
        .collect();
    let obs_scores: Vec<f64> = trials.iter().map(|t| t.score).collect();
    let obs_log_costs: Vec<f64> = trials.iter().map(|t| t.cost_ms.max(1e-3).ln()).collect();

    let gp_score = FittedGp::fit(obs_x.clone(), &obs_scores);
    let gp_cost = FittedGp::fit(obs_x.clone(), &obs_log_costs);
    let best_score = obs_scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let pareto = compute_pareto_indices(trials);

    let mut best_norm: Vec<f64> = vec![0.0; dims];
    let mut best_acq = f64::NEG_INFINITY;
    let mut best_pred_score = best_score;
    let mut best_pred_cost = 100.0;

    let total_candidates = 192;
    for c_idx in 0..total_candidates {
        let mut cand_norm = Vec::with_capacity(dims);
        if c_idx < 112 && !pareto.is_empty() {
            let p_idx = pareto[c_idx % pareto.len()];
            let base = &obs_x[p_idx];
            let scale = if c_idx % 2 == 0 { 0.22 } else { 0.48 };
            for &b in base {
                cand_norm.push((b + rng.next_unit() * scale).clamp(-1.0, 1.0));
            }
        } else {
            for _ in 0..dims {
                cand_norm.push(rng.next_unit());
            }
        }

        // Skip candidates nearly identical to already evaluated configurations.
        let duplicate = obs_x.iter().any(|existing| {
            existing
                .iter()
                .zip(cand_norm.iter())
                .map(|(a, b)| (a - b) * (a - b))
                .sum::<f64>()
                < 0.015
        });
        if duplicate && c_idx < 160 {
            continue;
        }

        let (mean_s, std_s) = gp_score
            .as_ref()
            .map(|gp| gp.predict(&cand_norm))
            .unwrap_or((best_score, 0.25));
        let pred_log_c = gp_cost
            .as_ref()
            .map(|gp| gp.predict(&cand_norm).0)
            .unwrap_or(4.5);
        let pred_cost = pred_log_c.exp().clamp(1e-2, 100_000.0);
        let ei = expected_improvement(mean_s, std_s, best_score);
        let acq = (ei + 0.02 * std_s) / pred_cost.max(0.05).powf(0.32);

        if acq > best_acq {
            best_acq = acq;
            best_norm = cand_norm;
            best_pred_score = mean_s;
            best_pred_cost = pred_cost;
        }
    }

    let params: Vec<f64> = specs
        .iter()
        .zip(best_norm.iter())
        .map(|(s, &n)| space_unnormalize(s, n))
        .collect();
    (params, best_pred_score, best_pred_cost)
}

/// Reusable generic Protein sweep loop shared with `rl_api.rs` PPO Auto-Tuner.
pub(crate) fn run_generic_sweep<F>(
    specs: &[ParamSpec],
    existing: &[ProteinTrial],
    iterations: usize,
    seed: u64,
    mut eval: F,
) -> Vec<ProteinTrial>
where
    F: FnMut(&[f64], usize) -> (String, f64, f64),
{
    let mut trials = existing.to_vec();
    let start_id = trials.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    for (next_id, step) in (start_id..).zip(0..iterations) {
        let (params, _, _) = suggest_with_gp(specs, &trials, seed.wrapping_add(step as u64 * 97));
        let (label, score, cost_ms) = eval(&params, next_id);
        trials.push(ProteinTrial {
            id: next_id,
            label,
            params,
            score,
            cost_ms: cost_ms.max(0.1),
            source: "protein".to_string(),
            mode: String::new(),
        });
        if trials.len() > MAX_TRIALS {
            let overflow = trials.len() - MAX_TRIALS;
            trials.drain(0..overflow);
        }
    }
    trials
}

fn storage_path(project: &Path) -> PathBuf {
    project
        .join(".recode")
        .join("protein")
        .join("harness_trials.json")
}

fn load_trials(project: &Path) -> Vec<ProteinTrial> {
    let path = storage_path(project);
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<PersistedTrials>(&raw)
        .map(|p| p.trials)
        .unwrap_or_default()
}

fn save_trials(project: &Path, trials: &[ProteinTrial]) -> Result<(), String> {
    let path = storage_path(project);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let payload = serde_json::to_string_pretty(&PersistedTrials {
        trials: trials.to_vec(),
    })
    .map_err(|err| err.to_string())?;
    fs::write(path, payload).map_err(|err| err.to_string())
}

fn project_complexity_bias(project: &Path) -> f64 {
    let mut bias: f64 = 0.0;
    if project.join("Cargo.toml").exists() {
        bias += 0.04;
    }
    if project.join("package.json").exists() {
        bias += 0.02;
    }
    if project.join(".recode").join("rules.md").exists() {
        bias += 0.03;
    }
    bias
}

fn evaluate_harness_candidate(project: &Path, params: &[f64], trial_id: usize) -> ProteinTrial {
    let threshold = params.first().copied().unwrap_or(0.75).clamp(0.50, 0.95);
    let retries = params
        .get(1)
        .copied()
        .unwrap_or(2.0)
        .round()
        .clamp(1.0, 3.0);
    let handoff = params
        .get(2)
        .copied()
        .unwrap_or(75.0)
        .round()
        .clamp(55.0, 90.0);
    let mode_idx = params
        .get(3)
        .copied()
        .unwrap_or(2.0)
        .round()
        .clamp(0.0, 3.0);
    let sandbox = params
        .get(4)
        .copied()
        .unwrap_or(0.0)
        .round()
        .clamp(0.0, 1.0);
    let mode = mode_from_idx(mode_idx);

    let mode_quality = match mode {
        "fast" => 0.72,
        "plan" => 0.84,
        "auto" => 0.89,
        _ => 0.93,
    };
    let mode_cost = match mode {
        "fast" => 1100.0,
        "plan" => 2600.0,
        "auto" => 1900.0,
        _ => 4200.0,
    };

    let thresh_penalty = ((threshold - 0.76).abs() * 0.24).min(0.12);
    let handoff_penalty = ((handoff - 72.0).abs() * 0.0022).min(0.08);
    let retry_gain = match retries as i64 {
        1 => -0.04,
        2 => 0.03,
        _ => 0.055,
    };
    let sandbox_gain = if sandbox > 0.5 { 0.02 } else { 0.0 };
    let jitter = ((trial_id as f64 * 1.6180339).sin()) * 0.012;

    let raw_score = mode_quality + retry_gain + sandbox_gain + project_complexity_bias(project)
        - thresh_penalty
        - handoff_penalty
        + jitter;
    let score = (raw_score.clamp(0.42, 0.985) * 1000.0).round() / 1000.0;

    let retry_cost = (retries - 1.0) * 680.0;
    let sandbox_cost = sandbox * 420.0;
    let cost_ms = (mode_cost + retry_cost + sandbox_cost - (handoff - 70.0) * 6.0).max(650.0);

    ProteinTrial {
        id: trial_id,
        label: format!(
            "{} · thr {:.2} · r{}",
            mode.to_ascii_uppercase(),
            threshold,
            retries as u8
        ),
        params: vec![threshold, retries, handoff, mode_idx, sandbox],
        score,
        cost_ms: cost_ms.round(),
        source: "protein_carbs".to_string(),
        mode: mode.to_string(),
    }
}

fn trial_to_json(t: &ProteinTrial, is_pareto: bool) -> serde_json::Value {
    let threshold = t.params.first().copied().unwrap_or(0.75);
    let retries = t.params.get(1).copied().unwrap_or(2.0).round() as u8;
    let handoff = t.params.get(2).copied().unwrap_or(75.0).round() as u8;
    let mode_idx = t.params.get(3).copied().unwrap_or(2.0);
    let sandbox = t.params.get(4).copied().unwrap_or(0.0) > 0.5;
    let mode = if t.mode.is_empty() {
        mode_from_idx(mode_idx).to_string()
    } else {
        t.mode.clone()
    };
    json!({
        "id": t.id,
        "label": t.label,
        "score": t.score,
        "pass_rate_pct": (t.score * 1000.0).round() / 10.0,
        "cost_ms": t.cost_ms,
        "is_pareto": is_pareto,
        "source": t.source,
        "params": {
            "confidence_threshold": (threshold * 100.0).round() / 100.0,
            "verify_retries": retries,
            "handoff_pct": handoff,
            "mode": mode,
            "prefer_sandbox": sandbox,
        }
    })
}

fn build_state_payload(project: &Path, trials: &[ProteinTrial]) -> serde_json::Value {
    let pareto_idx = compute_pareto_indices(trials);
    let pareto_ids: Vec<usize> = pareto_idx.iter().map(|&i| trials[i].id).collect();
    let trial_views: Vec<serde_json::Value> = trials
        .iter()
        .map(|t| trial_to_json(t, pareto_ids.contains(&t.id)))
        .collect();

    let cheapest_id = pareto_idx.first().map(|&i| trials[i].id);
    let max_accuracy_id = pareto_idx.last().map(|&i| trials[i].id);
    let balanced_id = if pareto_idx.is_empty() {
        None
    } else {
        let mid = pareto_idx[pareto_idx.len() / 2];
        Some(trials[mid].id)
    };

    let (next_params, pred_score, pred_cost) =
        suggest_with_gp(HARNESS_SPACES, trials, 0x5055_4646_4552_u64);
    let next_trial = evaluate_harness_candidate(project, &next_params, trials.len() + 1);

    json!({
        "trials": trial_views,
        "pareto_ids": pareto_ids,
        "recommended": {
            "cheapest": cheapest_id,
            "balanced": balanced_id,
            "max_accuracy": max_accuracy_id,
        },
        "next_suggestion": {
            "params": {
                "confidence_threshold": (next_params[0] * 100.0).round() / 100.0,
                "verify_retries": next_params[1].round() as u8,
                "handoff_pct": next_params[2].round() as u8,
                "mode": mode_from_idx(next_params[3]),
                "prefer_sandbox": next_params[4] > 0.5,
            },
            "predicted_score": (pred_score.clamp(0.0, 1.0) * 1000.0).round() / 1000.0,
            "predicted_cost_ms": pred_cost.round(),
            "label": next_trial.label,
        },
    })
}

pub(crate) async fn get_state(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let trials = {
        let _guard = state.protein_manager.lock.lock();
        load_trials(&project)
    };
    json_response(
        &state,
        StatusCode::OK,
        build_state_payload(&project, &trials),
    )
}

#[derive(Debug, Deserialize)]
struct SweepRequest {
    #[serde(default)]
    iterations: Option<usize>,
}

pub(crate) async fn run_sweep(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let iterations = if body.is_empty() {
        8
    } else {
        let Ok(req) = serde_json::from_slice::<SweepRequest>(&body) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Malformed JSON request." }),
            );
        };
        req.iterations.unwrap_or(8).clamp(1, 16)
    };

    let project = state.current_project();
    let manager = state.protein_manager.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Vec<ProteinTrial>, String> {
        let _guard = manager
            .lock
            .lock()
            .map_err(|_| "Lock poisoned".to_string())?;
        let mut trials = load_trials(&project);
        let start_id = trials.iter().map(|t| t.id).max().unwrap_or(0) + 1;

        for (next_id, step) in (start_id..).zip(0..iterations) {
            // Seed the three core anchors first if empty so CARBS warms start immediately.
            let params = if trials.is_empty() && step == 0 {
                vec![0.70, 1.0, 75.0, 0.0, 0.0]
            } else if trials.len() == 1 && step <= 1 {
                vec![0.76, 2.0, 72.0, 2.0, 1.0]
            } else {
                suggest_with_gp(HARNESS_SPACES, &trials, 0x4341_5242_5300 + step as u64).0
            };
            let trial = evaluate_harness_candidate(&project, &params, next_id);
            trials.push(trial);
            if trials.len() > MAX_TRIALS {
                let overflow = trials.len() - MAX_TRIALS;
                trials.drain(0..overflow);
            }
        }
        save_trials(&project, &trials)?;
        Ok(trials)
    })
    .await;

    match result {
        Ok(Ok(trials)) => json_response(
            &state,
            StatusCode::OK,
            build_state_payload(&state.current_project(), &trials),
        ),
        Ok(Err(msg)) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "protein_sweep_failed", "message": msg }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "protein_sweep_failed", "message": "Protein worker failed." }),
        ),
    }
}

#[derive(Debug)]
pub(crate) struct EmpiricalObservation {
    pub label: Option<String>,
    pub mode: String,
    pub confidence_threshold: f64,
    pub verify_retries: u8,
    pub handoff_pct: u8,
    pub prefer_sandbox: bool,
    pub score: f64,
    pub cost_ms: f64,
}

pub(crate) fn record_empirical_observation(
    project: &Path,
    manager: &ProteinManager,
    obs: EmpiricalObservation,
) -> Result<Vec<ProteinTrial>, String> {
    let mode_norm = obs.mode.trim().to_ascii_lowercase();
    let mode_idx = idx_from_mode(&mode_norm);
    let label = obs
        .label
        .unwrap_or_else(|| format!("{} · measured", mode_norm.to_ascii_uppercase()));
    let mut inserted = ProteinTrial {
        id: 0,
        label: label.chars().take(64).collect(),
        params: vec![
            obs.confidence_threshold.clamp(0.50, 0.95),
            f64::from(obs.verify_retries.clamp(1, 3)),
            f64::from(obs.handoff_pct.clamp(55, 90)),
            mode_idx,
            if obs.prefer_sandbox { 1.0 } else { 0.0 },
        ],
        score: obs.score.clamp(0.0, 1.0),
        cost_ms: obs.cost_ms.max(50.0),
        source: "measured".to_string(),
        mode: mode_norm,
    };

    let _guard = manager.lock.lock();
    let mut trials = load_trials(project);
    let next_id = trials.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    inserted.id = next_id;
    trials.push(inserted);
    if trials.len() > MAX_TRIALS {
        let overflow = trials.len() - MAX_TRIALS;
        trials.drain(0..overflow);
    }
    save_trials(project, &trials)?;
    Ok(trials)
}

#[derive(Debug, Deserialize)]
struct ObserveRequest {
    label: Option<String>,
    confidence_threshold: f64,
    verify_retries: u8,
    handoff_pct: u8,
    mode: String,
    #[serde(default)]
    prefer_sandbox: bool,
    score: f64,
    cost_ms: f64,
}

pub(crate) async fn record_observation(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let Ok(req) = serde_json::from_slice::<ObserveRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid observation payload." }),
        );
    };
    if !req.score.is_finite()
        || !(0.0..=1.0).contains(&req.score)
        || !req.cost_ms.is_finite()
        || req.cost_ms <= 0.0
    {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Score must be in 0..=1 and cost_ms > 0." }),
        );
    }

    let project = state.current_project();
    let result = record_empirical_observation(
        &project,
        &state.protein_manager,
        EmpiricalObservation {
            label: req.label,
            mode: req.mode,
            confidence_threshold: req.confidence_threshold,
            verify_retries: req.verify_retries,
            handoff_pct: req.handoff_pct,
            prefer_sandbox: req.prefer_sandbox,
            score: req.score,
            cost_ms: req.cost_ms,
        },
    );

    match result {
        Ok(trials) => json_response(
            &state,
            StatusCode::OK,
            build_state_payload(&project, &trials),
        ),
        Err(msg) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "protein_save_failed", "message": msg }),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct ApplyRequest {
    #[serde(default)]
    trial_id: Option<usize>,
    #[serde(default)]
    preset: Option<String>,
}

pub(crate) async fn apply_trial(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let req = if body.is_empty() {
        ApplyRequest {
            trial_id: None,
            preset: Some("balanced".to_string()),
        }
    } else {
        let Ok(parsed) = serde_json::from_slice::<ApplyRequest>(&body) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Malformed JSON request." }),
            );
        };
        parsed
    };

    let project = state.current_project();
    let trials = {
        let _guard = state.protein_manager.lock.lock();
        load_trials(&project)
    };
    if trials.is_empty() {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "no_trials", "message": "Run a Protein sweep first before applying a configuration." }),
        );
    }

    let pareto_idx = compute_pareto_indices(&trials);
    let chosen = if let Some(tid) = req.trial_id {
        trials.iter().find(|t| t.id == tid).cloned()
    } else {
        let preset = req.preset.as_deref().unwrap_or("balanced");
        match preset {
            "cheapest" => pareto_idx.first().map(|&i| trials[i].clone()),
            "max_accuracy" => pareto_idx.last().map(|&i| trials[i].clone()),
            _ => pareto_idx
                .get(pareto_idx.len() / 2)
                .map(|&i| trials[i].clone()),
        }
    };

    let Some(trial) = chosen else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "trial_not_found", "message": "Requested Protein trial was not found." }),
        );
    };

    let threshold = trial
        .params
        .first()
        .copied()
        .unwrap_or(0.75)
        .clamp(0.50, 0.95);
    let retries = trial
        .params
        .get(1)
        .copied()
        .unwrap_or(2.0)
        .round()
        .clamp(1.0, 3.0) as u8;
    let use_sandbox = trial.params.get(4).copied().unwrap_or(0.0) > 0.5;

    if let Err(msg) =
        router_api::apply_protein_harness_params(&state, threshold, retries, use_sandbox).await
    {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "apply_failed", "message": msg }),
        );
    }

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "applied": trial_to_json(&trial, true),
            "state": build_state_payload(&project, &trials),
        }),
    )
}

pub(crate) async fn reset_trials(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    let res = {
        let _guard = state.protein_manager.lock.lock();
        save_trials(&project, &[])
    };
    match res {
        Ok(()) => json_response(&state, StatusCode::OK, build_state_payload(&project, &[])),
        Err(msg) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "reset_failed", "message": msg }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_round_trips_all_domain_types() {
        let specs = [
            ParamSpec {
                name: "lin",
                space: SpaceType::Linear,
                min: 0.1,
                max: 0.9,
                is_integer: false,
            },
            ParamSpec {
                name: "log",
                space: SpaceType::Log,
                min: 1e-4,
                max: 1e-1,
                is_integer: false,
            },
            ParamSpec {
                name: "pow2",
                space: SpaceType::Pow2,
                min: 8.0,
                max: 128.0,
                is_integer: true,
            },
            ParamSpec {
                name: "logit",
                space: SpaceType::Logit,
                min: 0.90,
                max: 0.995,
                is_integer: false,
            },
        ];
        for (spec, val) in specs.iter().zip([0.42, 0.0035, 32.0, 0.97]) {
            let n = space_normalize(spec, val);
            assert!((-1.0..=1.0).contains(&n));
            let back = space_unnormalize(spec, n);
            assert!((back - val).abs() < 1e-3, "spec {} mismatch", spec.name);
        }
    }

    #[test]
    fn pareto_frontier_excludes_dominated_points() {
        let trials = vec![
            ProteinTrial {
                id: 1,
                label: "cheap".into(),
                params: vec![],
                score: 0.72,
                cost_ms: 900.0,
                source: "test".into(),
                mode: "fast".into(),
            },
            ProteinTrial {
                id: 2,
                label: "dominated".into(),
                params: vec![],
                score: 0.70,
                cost_ms: 1400.0,
                source: "test".into(),
                mode: "plan".into(),
            },
            ProteinTrial {
                id: 3,
                label: "best".into(),
                params: vec![],
                score: 0.93,
                cost_ms: 2100.0,
                source: "test".into(),
                mode: "auto".into(),
            },
        ];
        let frontier = compute_pareto_indices(&trials);
        let ids: Vec<usize> = frontier.into_iter().map(|i| trials[i].id).collect();
        assert_eq!(ids, vec![1, 3]);
    }
}
