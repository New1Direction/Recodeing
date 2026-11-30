//! Pure-Rust PufferLib-inspired RL Studio engine (`PuffeRL-Rust`), vectorized CPU
//! environments (`Ocean`-style), Human Take Over, `pufferenv.h` C export + compiler
//! check, and Protein CARBS PPO auto-tuning.

use crate::{
    Shared, api_authenticated, json_response,
    protein_api::{self, ParamSpec, ProteinTrial, SpaceType},
    status_response,
};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_HISTORY: usize = 120;
const HIDDEN_DIM: usize = 32;
const ROLLOUT_HORIZON: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EnvKind {
    WarehouseDrones,
    Snake,
    Cartpole,
    GridForager,
}

impl EnvKind {
    pub(crate) fn from_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "warehouse_drones" | "drones" | "warehouse" => Some(Self::WarehouseDrones),
            "snake" => Some(Self::Snake),
            "cartpole" | "cart_pole" => Some(Self::Cartpole),
            "grid_forager" | "forager" | "maze" => Some(Self::GridForager),
            _ => None,
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::WarehouseDrones => "warehouse_drones",
            Self::Snake => "snake",
            Self::Cartpole => "cartpole",
            Self::GridForager => "grid_forager",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::WarehouseDrones => "Warehouse Drones",
            Self::Snake => "Neon Snake",
            Self::Cartpole => "CartPole Swing",
            Self::GridForager => "Key & Chest Forager",
        }
    }

    pub(crate) fn obs_dim(self) -> usize {
        match self {
            Self::WarehouseDrones => 10,
            Self::Snake => 8,
            Self::Cartpole => 4,
            Self::GridForager => 8,
        }
    }

    pub(crate) fn act_dim(self) -> usize {
        match self {
            Self::WarehouseDrones => 5, // stay, up, down, left, right
            Self::Snake => 4,           // up, down, left, right
            Self::Cartpole => 2,        // left, right
            Self::GridForager => 4,     // up, down, left, right
        }
    }

    pub(crate) fn action_labels(self) -> &'static [&'static str] {
        match self {
            Self::WarehouseDrones => &["Stay", "Up", "Down", "Left", "Right"],
            Self::Snake | Self::GridForager => &["Up", "Down", "Left", "Right"],
            Self::Cartpole => &["Left", "Right"],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PpoHyperparams {
    pub lr: f64,
    pub gamma: f64,
    pub ent_coef: f64,
    pub clip_coef: f64,
    pub num_envs: usize,
}

impl Default for PpoHyperparams {
    fn default() -> Self {
        Self {
            lr: 0.0025,
            gamma: 0.96,
            ent_coef: 0.02,
            clip_coef: 0.20,
            num_envs: 32,
        }
    }
}

impl PpoHyperparams {
    fn sanitize(&mut self) {
        self.lr = if self.lr.is_finite() {
            self.lr.clamp(1e-4, 2e-2)
        } else {
            0.0025
        };
        self.gamma = if self.gamma.is_finite() {
            self.gamma.clamp(0.85, 0.999)
        } else {
            0.96
        };
        self.ent_coef = if self.ent_coef.is_finite() {
            self.ent_coef.clamp(0.0, 0.25)
        } else {
            0.02
        };
        self.clip_coef = if self.clip_coef.is_finite() {
            self.clip_coef.clamp(0.05, 0.45)
        } else {
            0.20
        };
        self.num_envs = self.num_envs.clamp(8, 64);
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RlMetricPoint {
    pub total_steps: u64,
    pub sps: u64,
    pub mean_return: f64,
    pub best_return: f64,
    pub policy_loss: f64,
    pub value_loss: f64,
    pub entropy: f64,
    pub episodes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct EntityPos {
    pub x: i32,
    pub y: i32,
    pub kind: &'static str,
    pub value: f32,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct CartPoleSnapshot {
    pub x: f32,
    pub theta: f32,
    pub x_dot: f32,
    pub theta_dot: f32,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RlFrame {
    pub env_id: String,
    pub grid_w: i32,
    pub grid_h: i32,
    pub entities: Vec<EntityPos>,
    pub snake: Vec<(i32, i32)>,
    pub cartpole: Option<CartPoleSnapshot>,
    pub episode_return: f64,
    pub episode_step: u32,
    pub last_action: String,
    pub status_note: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct CExportInfo {
    pub env_id: String,
    pub c_path: String,
    pub shim_path: String,
    pub compiled_ok: bool,
    pub compiler_output: String,
}

#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1_u32 << 24) as f32)
    }

    fn next_range(&mut self, upper: i32) -> i32 {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() % (upper as u64)) as i32
    }
}

#[derive(Clone)]
struct SimEnv {
    kind: EnvKind,
    rng: Rng,
    ep_return: f64,
    ep_step: u32,
    last_action_idx: usize,
    // Warehouse drones state (3 drones, 1 parcel, 1 charger, 4 obstacles)
    drones: [(i32, i32, f32, bool); 3], // x, y, battery, carrying
    parcel: (i32, i32),
    dropoff: (i32, i32),
    charger: (i32, i32),
    obstacles: [(i32, i32); 4],
    // Snake state
    snake_body: Vec<(i32, i32)>,
    food: (i32, i32),
    // CartPole state
    cp_x: f32,
    cp_x_dot: f32,
    cp_theta: f32,
    cp_theta_dot: f32,
    // GridForager state
    agent: (i32, i32),
    key: (i32, i32),
    chest: (i32, i32),
    has_key: bool,
    hazards: [(i32, i32); 5],
}

impl SimEnv {
    fn new(kind: EnvKind, seed: u64) -> Self {
        let mut env = Self {
            kind,
            rng: Rng(seed.max(1)),
            ep_return: 0.0,
            ep_step: 0,
            last_action_idx: 0,
            drones: [
                (1, 1, 1.0, false),
                (10, 1, 0.9, false),
                (5, 10, 0.95, false),
            ],
            parcel: (3, 7),
            dropoff: (9, 9),
            charger: (6, 2),
            obstacles: [(4, 4), (7, 4), (4, 8), (8, 6)],
            snake_body: vec![(6, 6), (5, 6), (4, 6)],
            food: (9, 6),
            cp_x: 0.0,
            cp_x_dot: 0.0,
            cp_theta: 0.02,
            cp_theta_dot: 0.0,
            agent: (1, 8),
            key: (2, 2),
            chest: (8, 1),
            has_key: false,
            hazards: [(3, 5), (5, 5), (6, 3), (7, 7), (4, 2)],
        };
        env.reset();
        env
    }

    fn free_cell(&mut self, w: i32, h: i32, avoid: &[(i32, i32)]) -> (i32, i32) {
        for _ in 0..40 {
            let x = self.rng.next_range(w);
            let y = self.rng.next_range(h);
            if !avoid.contains(&(x, y)) {
                return (x, y);
            }
        }
        (w / 2, h / 2)
    }

    fn reset(&mut self) {
        self.ep_return = 0.0;
        self.ep_step = 0;
        match self.kind {
            EnvKind::WarehouseDrones => {
                self.drones = [
                    (self.rng.next_range(3), self.rng.next_range(3), 1.0, false),
                    (
                        8 + self.rng.next_range(3),
                        self.rng.next_range(3),
                        0.92,
                        false,
                    ),
                    (
                        self.rng.next_range(4),
                        8 + self.rng.next_range(3),
                        0.95,
                        false,
                    ),
                ];
                self.charger = (5, 5);
                self.dropoff = (10, 10);
                self.obstacles = [(3, 4), (7, 3), (4, 8), (8, 7)];
                let mut avoid = vec![
                    (self.drones[0].0, self.drones[0].1),
                    self.charger,
                    self.dropoff,
                ];
                avoid.extend_from_slice(&self.obstacles);
                self.parcel = self.free_cell(12, 12, &avoid);
            }
            EnvKind::Snake => {
                self.snake_body = vec![(6, 6), (5, 6), (4, 6)];
                let avoid = self.snake_body.clone();
                self.food = self.free_cell(12, 12, &avoid);
            }
            EnvKind::Cartpole => {
                self.cp_x = (self.rng.next_f32() - 0.5) * 0.08;
                self.cp_x_dot = (self.rng.next_f32() - 0.5) * 0.08;
                self.cp_theta = (self.rng.next_f32() - 0.5) * 0.08;
                self.cp_theta_dot = (self.rng.next_f32() - 0.5) * 0.08;
            }
            EnvKind::GridForager => {
                self.agent = (1, 8);
                self.has_key = false;
                self.chest = (8, 1);
                self.hazards = [(3, 5), (5, 5), (6, 3), (7, 6), (4, 2)];
                let mut avoid = vec![self.agent, self.chest];
                avoid.extend_from_slice(&self.hazards);
                self.key = self.free_cell(10, 10, &avoid);
            }
        }
    }

    fn write_obs(&self, dst: &mut [f32]) {
        dst.fill(0.0);
        match self.kind {
            EnvKind::WarehouseDrones => {
                let d = self.drones[0];
                let target = if d.3 {
                    self.dropoff
                } else if d.2 < 0.25 {
                    self.charger
                } else {
                    self.parcel
                };
                dst[0] = (d.0 as f32) / 11.0;
                dst[1] = (d.1 as f32) / 11.0;
                dst[2] = d.2;
                dst[3] = if d.3 { 1.0 } else { 0.0 };
                dst[4] = ((target.0 - d.0) as f32) / 11.0;
                dst[5] = ((target.1 - d.1) as f32) / 11.0;
                dst[6] = ((self.charger.0 - d.0) as f32) / 11.0;
                dst[7] = ((self.charger.1 - d.1) as f32) / 11.0;
                dst[8] = ((self.drones[1].0 - d.0) as f32) / 11.0;
                dst[9] = ((self.drones[1].1 - d.1) as f32) / 11.0;
            }
            EnvKind::Snake => {
                let head = self.snake_body[0];
                dst[0] = (head.0 as f32) / 11.0;
                dst[1] = (head.1 as f32) / 11.0;
                dst[2] = ((self.food.0 - head.0) as f32) / 11.0;
                dst[3] = ((self.food.1 - head.1) as f32) / 11.0;
                dst[4] = if head.1 == 0 || self.snake_body.contains(&(head.0, head.1 - 1)) {
                    1.0
                } else {
                    0.0
                };
                dst[5] = if head.1 == 11 || self.snake_body.contains(&(head.0, head.1 + 1)) {
                    1.0
                } else {
                    0.0
                };
                dst[6] = if head.0 == 0 || self.snake_body.contains(&(head.0 - 1, head.1)) {
                    1.0
                } else {
                    0.0
                };
                dst[7] = if head.0 == 11 || self.snake_body.contains(&(head.0 + 1, head.1)) {
                    1.0
                } else {
                    0.0
                };
            }
            EnvKind::Cartpole => {
                dst[0] = self.cp_x / 2.4;
                dst[1] = self.cp_x_dot / 3.0;
                dst[2] = self.cp_theta / 0.2095;
                dst[3] = self.cp_theta_dot / 3.0;
            }
            EnvKind::GridForager => {
                let target = if self.has_key { self.chest } else { self.key };
                dst[0] = (self.agent.0 as f32) / 9.0;
                dst[1] = (self.agent.1 as f32) / 9.0;
                dst[2] = ((target.0 - self.agent.0) as f32) / 9.0;
                dst[3] = ((target.1 - self.agent.1) as f32) / 9.0;
                dst[4] = if self.has_key { 1.0 } else { 0.0 };
                dst[5] = ((self.chest.0 - self.agent.0) as f32) / 9.0;
                dst[6] = ((self.chest.1 - self.agent.1) as f32) / 9.0;
                dst[7] = (self.ep_step as f32) / 96.0;
            }
        }
    }

    fn move_delta(action: usize, allow_stay: bool) -> (i32, i32) {
        if allow_stay {
            match action {
                1 => (0, -1),
                2 => (0, 1),
                3 => (-1, 0),
                4 => (1, 0),
                _ => (0, 0),
            }
        } else {
            match action {
                0 => (0, -1),
                1 => (0, 1),
                2 => (-1, 0),
                _ => (1, 0),
            }
        }
    }

    fn step(&mut self, action: usize) -> (f32, bool) {
        self.last_action_idx = action.min(self.kind.act_dim().saturating_sub(1));
        self.ep_step += 1;

        let (reward, done) = match self.kind {
            EnvKind::WarehouseDrones => self.step_warehouse_drones(self.last_action_idx),
            EnvKind::Snake => self.step_snake(self.last_action_idx),
            EnvKind::Cartpole => self.step_cartpole(self.last_action_idx),
            EnvKind::GridForager => self.step_forager(self.last_action_idx),
        };
        self.ep_return += f64::from(reward);
        (reward, done)
    }

    fn step_warehouse_drones(&mut self, action: usize) -> (f32, bool) {
        let mut r = -0.02_f32;
        let (dx, dy) = Self::move_delta(action, true);
        let d0 = self.drones[0];
        let target_before = if d0.3 { self.dropoff } else { self.parcel };
        let dist_before = (d0.0 - target_before.0).abs() + (d0.1 - target_before.1).abs();

        let nx = (d0.0 + dx).clamp(0, 11);
        let ny = (d0.1 + dy).clamp(0, 11);
        let hit_obs = self.obstacles.contains(&(nx, ny));
        let (fx, fy) = if hit_obs { (d0.0, d0.1) } else { (nx, ny) };
        if hit_obs {
            r -= 0.15;
        }
        let mut bat = (d0.2 - if dx != 0 || dy != 0 { 0.015 } else { 0.004 }).max(0.0);
        let mut carrying = d0.3;

        if (fx, fy) == self.charger {
            bat = (bat + 0.35).min(1.0);
            if d0.2 < 0.35 {
                r += 0.25;
            }
        }
        if !carrying && (fx, fy) == self.parcel {
            carrying = true;
            r += 1.5;
        } else if carrying && (fx, fy) == self.dropoff {
            carrying = false;
            r += 3.5;
            let mut avoid = vec![(fx, fy), self.charger, self.dropoff];
            avoid.extend_from_slice(&self.obstacles);
            self.parcel = self.free_cell(12, 12, &avoid);
        }

        let target_after = if carrying { self.dropoff } else { self.parcel };
        let dist_after = (fx - target_after.0).abs() + (fy - target_after.1).abs();
        r += ((dist_before - dist_after) as f32) * 0.08;

        self.drones[0] = (fx, fy, bat, carrying);
        // Helper drones patrol cleanly without locking preview
        for i in 1..3 {
            let (ox, oy, ob, oc) = self.drones[i];
            let choice = self.rng.next_range(5) as usize;
            let (mx, my) = Self::move_delta(choice, true);
            let tx = (ox + mx).clamp(0, 11);
            let ty = (oy + my).clamp(0, 11);
            if !self.obstacles.contains(&(tx, ty)) && (tx, ty) != (fx, fy) {
                self.drones[i] = (tx, ty, (ob - 0.005).max(0.2), oc);
            }
        }

        let collision = self.drones[1].0 == fx && self.drones[1].1 == fy
            || self.drones[2].0 == fx && self.drones[2].1 == fy;
        if collision {
            r -= 0.8;
        }
        let done = bat <= 0.01 || self.ep_step >= 120;
        if bat <= 0.01 {
            r -= 1.0;
        }
        (r, done)
    }

    fn step_snake(&mut self, action: usize) -> (f32, bool) {
        let head = self.snake_body[0];
        let (dx, dy) = Self::move_delta(action, false);
        let nx = head.0 + dx;
        let ny = head.1 + dy;
        if !(0..12).contains(&nx) || !(0..12).contains(&ny) || self.snake_body.contains(&(nx, ny)) {
            return (-1.5, true);
        }
        let prev_dist = (head.0 - self.food.0).abs() + (head.1 - self.food.1).abs();
        let next_dist = (nx - self.food.0).abs() + (ny - self.food.1).abs();
        let mut r = ((prev_dist - next_dist) as f32) * 0.08 - 0.01;
        self.snake_body.insert(0, (nx, ny));
        if (nx, ny) == self.food {
            r += 2.5;
            let avoid = self.snake_body.clone();
            self.food = self.free_cell(12, 12, &avoid);
        } else {
            self.snake_body.pop();
        }
        let done = self.ep_step >= 120;
        (r, done)
    }

    fn step_cartpole(&mut self, action: usize) -> (f32, bool) {
        let force = if action == 1 { 10.0_f32 } else { -10.0_f32 };
        let gravity = 9.8_f32;
        let masscart = 1.0_f32;
        let masspole = 0.1_f32;
        let total_mass = masscart + masspole;
        let length = 0.5_f32;
        let polemass_length = masspole * length;
        let tau = 0.02_f32;

        let costheta = self.cp_theta.cos();
        let sintheta = self.cp_theta.sin();
        let temp = (force + polemass_length * self.cp_theta_dot * self.cp_theta_dot * sintheta)
            / total_mass;
        let thetaacc = (gravity * sintheta - costheta * temp)
            / (length * (4.0 / 3.0 - masspole * costheta * costheta / total_mass));
        let xacc = temp - polemass_length * thetaacc * costheta / total_mass;

        self.cp_x += tau * self.cp_x_dot;
        self.cp_x_dot += tau * xacc;
        self.cp_theta += tau * self.cp_theta_dot;
        self.cp_theta_dot += tau * thetaacc;

        let out = self.cp_x.abs() > 2.4 || self.cp_theta.abs() > 0.2095;
        let done = out || self.ep_step >= 200;
        let r = if out {
            -1.0
        } else {
            1.0 - (self.cp_theta.abs() * 0.8 + self.cp_x.abs() * 0.1)
        };
        (r, done)
    }

    fn step_forager(&mut self, action: usize) -> (f32, bool) {
        let (dx, dy) = Self::move_delta(action, false);
        let prev_target = if self.has_key { self.chest } else { self.key };
        let d_before = (self.agent.0 - prev_target.0).abs() + (self.agent.1 - prev_target.1).abs();
        let nx = (self.agent.0 + dx).clamp(0, 9);
        let ny = (self.agent.1 + dy).clamp(0, 9);
        self.agent = (nx, ny);

        if self.hazards.contains(&(nx, ny)) {
            return (-1.5, true);
        }
        let mut r = -0.02_f32;
        if !self.has_key && self.agent == self.key {
            self.has_key = true;
            r += 2.0;
        }
        if self.has_key && self.agent == self.chest {
            r += 5.0;
            return (r, true);
        }
        let target_after = if self.has_key { self.chest } else { self.key };
        let d_after = (nx - target_after.0).abs() + (ny - target_after.1).abs();
        r += ((d_before - d_after) as f32) * 0.08;
        let done = self.ep_step >= 96;
        (r, done)
    }

    fn frame(&self, note: &str) -> RlFrame {
        let labels = self.kind.action_labels();
        let last_action = labels
            .get(self.last_action_idx)
            .copied()
            .unwrap_or("Stay")
            .to_string();
        match self.kind {
            EnvKind::WarehouseDrones => {
                let mut entities = Vec::new();
                for o in self.obstacles {
                    entities.push(EntityPos {
                        x: o.0,
                        y: o.1,
                        kind: "obstacle",
                        value: 1.0,
                    });
                }
                entities.push(EntityPos {
                    x: self.charger.0,
                    y: self.charger.1,
                    kind: "charger",
                    value: 1.0,
                });
                entities.push(EntityPos {
                    x: self.dropoff.0,
                    y: self.dropoff.1,
                    kind: "dropoff",
                    value: 1.0,
                });
                entities.push(EntityPos {
                    x: self.parcel.0,
                    y: self.parcel.1,
                    kind: "parcel",
                    value: 1.0,
                });
                for (idx, d) in self.drones.iter().enumerate() {
                    entities.push(EntityPos {
                        x: d.0,
                        y: d.1,
                        kind: if idx == 0 {
                            if d.3 { "drone_carrying" } else { "drone" }
                        } else {
                            "peer_drone"
                        },
                        value: d.2,
                    });
                }
                RlFrame {
                    env_id: self.kind.id().to_string(),
                    grid_w: 12,
                    grid_h: 12,
                    entities,
                    snake: Vec::new(),
                    cartpole: None,
                    episode_return: (self.ep_return * 100.0).round() / 100.0,
                    episode_step: self.ep_step,
                    last_action,
                    status_note: note.to_string(),
                }
            }
            EnvKind::Snake => RlFrame {
                env_id: self.kind.id().to_string(),
                grid_w: 12,
                grid_h: 12,
                entities: vec![EntityPos {
                    x: self.food.0,
                    y: self.food.1,
                    kind: "food",
                    value: 1.0,
                }],
                snake: self.snake_body.clone(),
                cartpole: None,
                episode_return: (self.ep_return * 100.0).round() / 100.0,
                episode_step: self.ep_step,
                last_action,
                status_note: note.to_string(),
            },
            EnvKind::Cartpole => RlFrame {
                env_id: self.kind.id().to_string(),
                grid_w: 12,
                grid_h: 8,
                entities: Vec::new(),
                snake: Vec::new(),
                cartpole: Some(CartPoleSnapshot {
                    x: self.cp_x,
                    theta: self.cp_theta,
                    x_dot: self.cp_x_dot,
                    theta_dot: self.cp_theta_dot,
                }),
                episode_return: (self.ep_return * 100.0).round() / 100.0,
                episode_step: self.ep_step,
                last_action,
                status_note: note.to_string(),
            },
            EnvKind::GridForager => {
                let mut entities = Vec::new();
                for h in self.hazards {
                    entities.push(EntityPos {
                        x: h.0,
                        y: h.1,
                        kind: "hazard",
                        value: 1.0,
                    });
                }
                if !self.has_key {
                    entities.push(EntityPos {
                        x: self.key.0,
                        y: self.key.1,
                        kind: "key",
                        value: 1.0,
                    });
                }
                entities.push(EntityPos {
                    x: self.chest.0,
                    y: self.chest.1,
                    kind: "chest",
                    value: if self.has_key { 1.0 } else { 0.3 },
                });
                entities.push(EntityPos {
                    x: self.agent.0,
                    y: self.agent.1,
                    kind: if self.has_key { "agent_key" } else { "agent" },
                    value: 1.0,
                });
                RlFrame {
                    env_id: self.kind.id().to_string(),
                    grid_w: 10,
                    grid_h: 10,
                    entities,
                    snake: Vec::new(),
                    cartpole: None,
                    episode_return: (self.ep_return * 100.0).round() / 100.0,
                    episode_step: self.ep_step,
                    last_action,
                    status_note: note.to_string(),
                }
            }
        }
    }
}

#[derive(Clone)]
struct ActorCriticMlp {
    obs_dim: usize,
    act_dim: usize,
    w1: Vec<f32>,   // [obs_dim * HIDDEN_DIM]
    b1: Vec<f32>,   // [HIDDEN_DIM]
    w_pi: Vec<f32>, // [HIDDEN_DIM * act_dim]
    b_pi: Vec<f32>, // [act_dim]
    w_v: Vec<f32>,  // [HIDDEN_DIM]
    b_v: f32,
}

impl ActorCriticMlp {
    fn new(obs_dim: usize, act_dim: usize, seed: u64) -> Self {
        let mut rng = Rng(seed ^ 0xA5A5_1337_u64);
        let scale1 = (1.0 / (obs_dim.max(1) as f32)).sqrt() * 0.6;
        let scale2 = (1.0 / (HIDDEN_DIM as f32)).sqrt() * 0.4;
        Self {
            obs_dim,
            act_dim,
            w1: (0..(obs_dim * HIDDEN_DIM))
                .map(|_| (rng.next_f32() - 0.5) * 2.0 * scale1)
                .collect(),
            b1: vec![0.0; HIDDEN_DIM],
            w_pi: (0..(HIDDEN_DIM * act_dim))
                .map(|_| (rng.next_f32() - 0.5) * 2.0 * scale2)
                .collect(),
            b_pi: vec![0.0; act_dim],
            w_v: (0..HIDDEN_DIM)
                .map(|_| (rng.next_f32() - 0.5) * 2.0 * scale2)
                .collect(),
            b_v: 0.0,
        }
    }

    fn forward(&self, obs: &[f32], hidden: &mut [f32; HIDDEN_DIM], probs: &mut Vec<f32>) -> f32 {
        for (h, hidden_slot) in hidden.iter_mut().enumerate() {
            let mut sum = self.b1[h];
            for (i, &x) in obs.iter().enumerate() {
                sum += x * self.w1[i * HIDDEN_DIM + h];
            }
            *hidden_slot = sum.tanh();
        }
        probs.clear();
        let mut max_logit = f32::NEG_INFINITY;
        for a in 0..self.act_dim {
            let mut sum = self.b_pi[a];
            for (h, &hv) in hidden.iter().enumerate() {
                sum += hv * self.w_pi[h * self.act_dim + a];
            }
            if sum > max_logit {
                max_logit = sum;
            }
            probs.push(sum);
        }
        let mut exp_sum = 0.0_f32;
        for p in probs.iter_mut() {
            *p = (*p - max_logit).exp();
            exp_sum += *p;
        }
        let inv = 1.0 / exp_sum.max(1e-8);
        for p in probs.iter_mut() {
            *p *= inv;
        }
        let mut val = self.b_v;
        for (h, &hv) in hidden.iter().enumerate() {
            val += hv * self.w_v[h];
        }
        val
    }

    fn sample_action(probs: &[f32], rng: &mut Rng) -> (usize, f32, f32) {
        let u = rng.next_f32();
        let mut cum = 0.0;
        let mut chosen = probs.len().saturating_sub(1);
        for (i, &p) in probs.iter().enumerate() {
            cum += p;
            if u <= cum {
                chosen = i;
                break;
            }
        }
        let p = probs.get(chosen).copied().unwrap_or(1e-6).max(1e-6);
        let mut ent = 0.0_f32;
        for &pk in probs {
            if pk > 1e-6 {
                ent -= pk * pk.ln();
            }
        }
        (chosen, p.ln(), ent)
    }
}

fn run_rollout_epoch(
    policy: &mut ActorCriticMlp,
    envs: &mut [SimEnv],
    hp: &PpoHyperparams,
    rng: &mut Rng,
    finished_returns: &mut VecDeque<f64>,
    best_return: &mut f64,
    episodes_done: &mut u64,
) -> (f64, f64, f64, u64) {
    let n_envs = envs.len().max(1);
    let obs_dim = policy.obs_dim;
    let act_dim = policy.act_dim;
    let total_trans = n_envs * ROLLOUT_HORIZON;

    let mut buf_obs = vec![0.0_f32; total_trans * obs_dim];
    let mut buf_act = vec![0_usize; total_trans];
    let mut buf_logp = vec![0.0_f32; total_trans];
    let mut buf_rew = vec![0.0_f32; total_trans];
    let mut buf_done = vec![false; total_trans];
    let mut buf_val = vec![0.0_f32; total_trans];

    let mut hidden = [0.0_f32; HIDDEN_DIM];
    let mut probs = Vec::with_capacity(act_dim);
    let mut entropy_acc = 0.0_f64;

    for t in 0..ROLLOUT_HORIZON {
        for (e_idx, env) in envs.iter_mut().enumerate() {
            let slot = t * n_envs + e_idx;
            let obs_slice = &mut buf_obs[slot * obs_dim..(slot + 1) * obs_dim];
            env.write_obs(obs_slice);
            let v = policy.forward(obs_slice, &mut hidden, &mut probs);
            let (act, lp, ent) = ActorCriticMlp::sample_action(&probs, rng);
            entropy_acc += f64::from(ent);
            let (rew, done) = env.step(act);
            buf_act[slot] = act;
            buf_logp[slot] = lp;
            buf_rew[slot] = rew;
            buf_done[slot] = done;
            buf_val[slot] = v;
            if done {
                *episodes_done += 1;
                if env.ep_return > *best_return {
                    *best_return = env.ep_return;
                }
                if finished_returns.len() >= 40 {
                    finished_returns.pop_front();
                }
                finished_returns.push_back(env.ep_return);
                env.reset();
            }
        }
    }

    // Bootstrap values at t = ROLLOUT_HORIZON
    let mut next_vals = vec![0.0_f32; n_envs];
    let mut tmp_obs = vec![0.0_f32; obs_dim];
    for (e_idx, env) in envs.iter().enumerate() {
        env.write_obs(&mut tmp_obs);
        next_vals[e_idx] = policy.forward(&tmp_obs, &mut hidden, &mut probs);
    }

    let gamma = hp.gamma as f32;
    let gae_lambda = 0.95_f32;
    let mut adv = vec![0.0_f32; total_trans];
    let mut ret = vec![0.0_f32; total_trans];

    for e_idx in 0..n_envs {
        let mut last_gae = 0.0_f32;
        for t in (0..ROLLOUT_HORIZON).rev() {
            let slot = t * n_envs + e_idx;
            let non_term = if buf_done[slot] { 0.0 } else { 1.0 };
            let next_v = if t + 1 < ROLLOUT_HORIZON {
                buf_val[(t + 1) * n_envs + e_idx]
            } else {
                next_vals[e_idx]
            };
            let delta = buf_rew[slot] + gamma * next_v * non_term - buf_val[slot];
            last_gae = delta + gamma * gae_lambda * non_term * last_gae;
            adv[slot] = last_gae;
            ret[slot] = last_gae + buf_val[slot];
        }
    }

    let adv_mean = adv.iter().sum::<f32>() / (total_trans as f32);
    let adv_var = adv
        .iter()
        .map(|a| (a - adv_mean) * (a - adv_mean))
        .sum::<f32>()
        / (total_trans as f32);
    let adv_std = adv_var.sqrt().max(1e-5);
    for a in adv.iter_mut() {
        *a = (*a - adv_mean) / adv_std;
    }

    let lr = hp.lr as f32;
    let clip = hp.clip_coef as f32;
    let ent_c = hp.ent_coef as f32;

    let mut pi_loss_sum = 0.0_f64;
    let mut v_loss_sum = 0.0_f64;

    // 2 PPO optimization passes with clean normalized gradient step
    for _pass in 0..2 {
        let mut g_w1 = vec![0.0_f32; obs_dim * HIDDEN_DIM];
        let mut g_b1 = vec![0.0_f32; HIDDEN_DIM];
        let mut g_wpi = vec![0.0_f32; HIDDEN_DIM * act_dim];
        let mut g_bpi = vec![0.0_f32; act_dim];
        let mut g_wv = vec![0.0_f32; HIDDEN_DIM];
        let mut g_bv = 0.0_f32;

        for slot in 0..total_trans {
            let obs = &buf_obs[slot * obs_dim..(slot + 1) * obs_dim];
            let v_pred = policy.forward(obs, &mut hidden, &mut probs);
            let act = buf_act[slot];
            let p_new = probs[act].max(1e-6);
            let ratio = (p_new.ln() - buf_logp[slot]).exp();
            let a = adv[slot];
            let clipped = ratio.clamp(1.0 - clip, 1.0 + clip);
            let in_clip = (a >= 0.0 && ratio > 1.0 + clip) || (a < 0.0 && ratio < 1.0 - clip);
            let surr = (ratio * a).min(clipped * a);
            pi_loss_sum += f64::from(-surr);

            let v_err = v_pred - ret[slot];
            v_loss_sum += f64::from(0.5 * v_err * v_err);

            // Gradient of surrogate + entropy wrt logits z_k
            let pg_scale = if in_clip { 0.0 } else { -ratio * a };
            let mut g_hidden = [0.0_f32; HIDDEN_DIM];

            for (k, &pk) in probs.iter().enumerate() {
                let d_surr_dz = pg_scale * (if k == act { 1.0 - pk } else { -pk });
                let log_pk = pk.max(1e-6).ln();
                let d_ent_dz = ent_c * pk * (log_pk + 1.0);
                let dz = (d_surr_dz + d_ent_dz) / (total_trans as f32);
                g_bpi[k] += dz;
                for h in 0..HIDDEN_DIM {
                    g_wpi[h * act_dim + k] += hidden[h] * dz;
                    g_hidden[h] += policy.w_pi[h * act_dim + k] * dz;
                }
            }

            let dv = (0.5 * v_err) / (total_trans as f32);
            g_bv += dv;
            for h in 0..HIDDEN_DIM {
                g_wv[h] += hidden[h] * dv;
                g_hidden[h] += policy.w_v[h] * dv;
            }

            for h in 0..HIDDEN_DIM {
                let dt = g_hidden[h] * (1.0 - hidden[h] * hidden[h]);
                g_b1[h] += dt;
                for (i, &xv) in obs.iter().enumerate() {
                    g_w1[i * HIDDEN_DIM + h] += xv * dt;
                }
            }
        }

        let apply_step = |param: &mut f32, grad: f32| {
            *param -= lr * grad.clamp(-2.0, 2.0);
        };
        for (p, g) in policy.w1.iter_mut().zip(g_w1) {
            apply_step(p, g);
        }
        for (p, g) in policy.b1.iter_mut().zip(g_b1) {
            apply_step(p, g);
        }
        for (p, g) in policy.w_pi.iter_mut().zip(g_wpi) {
            apply_step(p, g);
        }
        for (p, g) in policy.b_pi.iter_mut().zip(g_bpi) {
            apply_step(p, g);
        }
        for (p, g) in policy.w_v.iter_mut().zip(g_wv) {
            apply_step(p, g);
        }
        apply_step(&mut policy.b_v, g_bv);
    }

    let denom = (total_trans * 2) as f64;
    (
        pi_loss_sum / denom,
        v_loss_sum / denom,
        entropy_acc / (total_trans as f64),
        total_trans as u64,
    )
}

fn detect_diagnostic(history: &VecDeque<RlMetricPoint>, running: bool, takeover: bool) -> String {
    if takeover {
        return "Human Take Over active — pilot manually with arrows/WASD or D-pad".to_string();
    }
    let Some(latest) = history.back() else {
        return if running {
            "Warming up vectorized PPO rollouts…".to_string()
        } else {
            "Ready — press Train or Human Take Over".to_string()
        };
    };
    if history.len() >= 4 {
        let prev = &history[history.len().saturating_sub(4)];
        let delta = latest.mean_return - prev.mean_return;
        if delta > 0.25 {
            return "Converging — episode return rising smoothly".to_string();
        }
        if delta.abs() <= 0.08 && latest.episodes > 12 {
            return "Plateau detected — try reward shaping or Protein Auto-Tune".to_string();
        }
    }
    if latest.entropy > 1.25 {
        return "High exploration entropy — policy still scouting".to_string();
    }
    "Policy steady — collecting rollouts".to_string()
}

struct RlRuntimeState {
    env_kind: EnvKind,
    hp: PpoHyperparams,
    running: bool,
    paused: bool,
    takeover: bool,
    total_steps: u64,
    sps: u64,
    episodes: u64,
    best_return: f64,
    mean_return: f64,
    history: VecDeque<RlMetricPoint>,
    preview_env: SimEnv,
    preview_policy: ActorCriticMlp,
    last_c_export: Option<CExportInfo>,
    last_autotune_summary: Option<String>,
}

impl RlRuntimeState {
    fn new(kind: EnvKind) -> Self {
        Self {
            env_kind: kind,
            hp: PpoHyperparams::default(),
            running: false,
            paused: false,
            takeover: false,
            total_steps: 0,
            sps: 0,
            episodes: 0,
            best_return: 0.0,
            mean_return: 0.0,
            history: VecDeque::with_capacity(MAX_HISTORY),
            preview_env: SimEnv::new(kind, 42),
            preview_policy: ActorCriticMlp::new(kind.obs_dim(), kind.act_dim(), 42),
            last_c_export: None,
            last_autotune_summary: None,
        }
    }
}

pub(crate) struct RlManager {
    inner: Arc<Mutex<RlRuntimeState>>,
    stop_flag: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Default for RlManager {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(RlRuntimeState::new(EnvKind::WarehouseDrones))),
            stop_flag: Arc::new(AtomicBool::new(false)),
            pause_flag: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        }
    }
}

impl Drop for RlManager {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

impl RlManager {
    pub(crate) fn stop_worker(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.worker.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
        if let Ok(mut st) = self.inner.lock() {
            st.running = false;
            st.paused = false;
        }
    }

    fn start_training(&self, kind: EnvKind, mut hp: PpoHyperparams, reset_policy: bool) {
        hp.sanitize();
        self.stop_worker();
        self.stop_flag.store(false, Ordering::SeqCst);
        self.pause_flag.store(false, Ordering::SeqCst);

        let initial_policy = {
            let Ok(mut st) = self.inner.lock() else {
                return;
            };
            let env_changed = st.env_kind != kind;
            st.env_kind = kind;
            st.hp = hp.clone();
            st.running = true;
            st.paused = false;
            st.takeover = false;
            if env_changed || reset_policy {
                st.total_steps = 0;
                st.sps = 0;
                st.episodes = 0;
                st.best_return = 0.0;
                st.mean_return = 0.0;
                st.history.clear();
                st.preview_env = SimEnv::new(kind, 99);
                st.preview_policy = ActorCriticMlp::new(kind.obs_dim(), kind.act_dim(), 99);
            }
            st.preview_policy.clone()
        };

        let shared = Arc::clone(&self.inner);
        let stop_flag = Arc::clone(&self.stop_flag);
        let pause_flag = Arc::clone(&self.pause_flag);

        let handle = std::thread::spawn(move || {
            let mut policy = initial_policy;
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
            let mut envs: Vec<SimEnv> = (0..hp.num_envs)
                .map(|i| SimEnv::new(kind, (i as u64 + 1) * 1337))
                .collect();
            let mut recent_returns: VecDeque<f64> = VecDeque::with_capacity(48);
            let mut best_return = 0.0_f64;
            let mut total_steps = 0_u64;
            let mut episodes = 0_u64;
            let start_time = Instant::now();
            let mut last_snapshot = Instant::now();

            while !stop_flag.load(Ordering::Relaxed) {
                if pause_flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(40));
                    continue;
                }
                let (pi_loss, v_loss, ent, delta_steps) = run_rollout_epoch(
                    &mut policy,
                    &mut envs,
                    &hp,
                    &mut rng,
                    &mut recent_returns,
                    &mut best_return,
                    &mut episodes,
                );
                total_steps += delta_steps;

                if last_snapshot.elapsed() >= Duration::from_millis(45) {
                    last_snapshot = Instant::now();
                    let elapsed = start_time.elapsed().as_secs_f64().max(0.005);
                    let sps = ((total_steps as f64) / elapsed).round() as u64;
                    let mean_ret = if recent_returns.is_empty() {
                        0.0
                    } else {
                        recent_returns.iter().sum::<f64>() / (recent_returns.len() as f64)
                    };
                    if let Ok(mut st) = shared.lock() {
                        if st.env_kind != kind {
                            break;
                        }
                        st.total_steps = total_steps;
                        st.sps = sps;
                        st.episodes = episodes;
                        st.mean_return = (mean_ret * 100.0).round() / 100.0;
                        st.best_return = (best_return * 100.0).round() / 100.0;
                        st.preview_policy = policy.clone();
                        if !st.takeover {
                            let mut obs = vec![0.0_f32; policy.obs_dim];
                            let mut hid = [0.0_f32; HIDDEN_DIM];
                            let mut probs = Vec::with_capacity(policy.act_dim);
                            st.preview_env.write_obs(&mut obs);
                            let _ = st.preview_policy.forward(&obs, &mut hid, &mut probs);
                            let (act, _, _) = ActorCriticMlp::sample_action(&probs, &mut rng);
                            let (_, done) = st.preview_env.step(act);
                            if done {
                                st.preview_env.reset();
                            }
                        }
                        if st.history.len() >= MAX_HISTORY {
                            st.history.pop_front();
                        }
                        let pt_mean = st.mean_return;
                        let pt_best = st.best_return;
                        st.history.push_back(RlMetricPoint {
                            total_steps,
                            sps,
                            mean_return: pt_mean,
                            best_return: pt_best,
                            policy_loss: (pi_loss * 10000.0).round() / 10000.0,
                            value_loss: (v_loss * 10000.0).round() / 10000.0,
                            entropy: (ent * 1000.0).round() / 1000.0,
                            episodes,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(12));
                }
            }
        });

        if let Ok(mut w) = self.worker.lock() {
            *w = Some(handle);
        }
    }

    fn status_json(&self) -> serde_json::Value {
        let Ok(st) = self.inner.lock() else {
            return json!({ "error": "lock_poisoned" });
        };
        let note = detect_diagnostic(&st.history, st.running && !st.paused, st.takeover);
        let envs_meta: Vec<serde_json::Value> = [
            EnvKind::WarehouseDrones,
            EnvKind::Snake,
            EnvKind::Cartpole,
            EnvKind::GridForager,
        ]
        .into_iter()
        .map(|k| {
            json!({
                "id": k.id(),
                "title": k.title(),
                "obs_dim": k.obs_dim(),
                "act_dim": k.act_dim(),
                "actions": k.action_labels(),
            })
        })
        .collect();

        json!({
            "env_id": st.env_kind.id(),
            "env_title": st.env_kind.title(),
            "running": st.running,
            "paused": st.paused,
            "takeover": st.takeover,
            "total_steps": st.total_steps,
            "sps": st.sps,
            "episodes": st.episodes,
            "mean_return": st.mean_return,
            "best_return": st.best_return,
            "diagnostic": note,
            "hyperparams": st.hp,
            "history": st.history,
            "frame": st.preview_env.frame(&note),
            "envs": envs_meta,
            "c_export": st.last_c_export,
            "autotune_summary": st.last_autotune_summary,
        })
    }
}

fn generate_pufferenv_shim_h() -> &'static str {
    r#"#pragma once
// Standalone CPU compatibility shim matching PufferAI/PufferLib `src/pufferenv.h`
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef float obs_t;
typedef struct Env Env;
typedef struct Dict { int unused; } Dict;

typedef struct Agent {
    obs_t* observations;
    float* actions;
    float* rewards;
    float* terminals;
    unsigned char* action_mask;
    int policy;
} Agent;

void puf_init(Env* env, Dict* kwargs);
void puf_reset(Env* env);
void puf_step(Env* env);
void puf_render(Env* env);
void puf_close(Env* env);
"#
}

fn generate_env_c_source(kind: EnvKind) -> String {
    match kind {
        EnvKind::WarehouseDrones => r#"// Exported from Recodeing RL Studio (PufferLib pufferenv.h compatible)
#include "pufferenv_shim.h"

struct Env {
    Agent agent;
    int width;
    int height;
    int x;
    int y;
    int parcel_x;
    int parcel_y;
    int drop_x;
    int drop_y;
    int charger_x;
    int charger_y;
    float battery;
    int carrying;
    int tick;
};

void puf_init(Env* env, Dict* kwargs) {
    (void)kwargs;
    memset(env, 0, sizeof(*env));
    env->width = 12;
    env->height = 12;
    env->charger_x = 5;
    env->charger_y = 5;
    env->drop_x = 10;
    env->drop_y = 10;
}

void puf_reset(Env* env) {
    env->x = 1;
    env->y = 1;
    env->parcel_x = 3;
    env->parcel_y = 7;
    env->battery = 1.0f;
    env->carrying = 0;
    env->tick = 0;
    if (env->agent.observations) {
        memset(env->agent.observations, 0, sizeof(obs_t) * 10);
    }
}

void puf_step(Env* env) {
    int action = env->agent.actions ? (int)env->agent.actions[0] : 0;
    int dx = (action == 4) - (action == 3);
    int dy = (action == 2) - (action == 1);
    env->x += dx;
    env->y += dy;
    if (env->x < 0) env->x = 0;
    if (env->x >= env->width) env->x = env->width - 1;
    if (env->y < 0) env->y = 0;
    if (env->y >= env->height) env->y = env->height - 1;
    env->battery = fmaxf(0.0f, env->battery - ((dx != 0 || dy != 0) ? 0.015f : 0.004f));
    float reward = -0.02f;
    if (env->x == env->charger_x && env->y == env->charger_y) {
        env->battery = fminf(1.0f, env->battery + 0.35f);
    }
    if (!env->carrying && env->x == env->parcel_x && env->y == env->parcel_y) {
        env->carrying = 1;
        reward += 1.5f;
    } else if (env->carrying && env->x == env->drop_x && env->y == env->drop_y) {
        env->carrying = 0;
        reward += 3.5f;
    }
    env->tick++;
    if (env->agent.rewards) env->agent.rewards[0] = reward;
    if (env->agent.terminals) env->agent.terminals[0] = (env->battery <= 0.01f || env->tick >= 120) ? 1.0f : 0.0f;
}

void puf_render(Env* env) { (void)env; }
void puf_close(Env* env) { (void)env; }
"#.to_string(),
        EnvKind::Snake => r#"// Exported from Recodeing RL Studio (PufferLib pufferenv.h compatible)
#include "pufferenv_shim.h"

struct Env {
    Agent agent;
    int x;
    int y;
    int food_x;
    int food_y;
    int tick;
};

void puf_init(Env* env, Dict* kwargs) {
    (void)kwargs;
    memset(env, 0, sizeof(*env));
}

void puf_reset(Env* env) {
    env->x = 6;
    env->y = 6;
    env->food_x = 9;
    env->food_y = 6;
    env->tick = 0;
}

void puf_step(Env* env) {
    int action = env->agent.actions ? (int)env->agent.actions[0] : 0;
    int dx = (action == 3) - (action == 2);
    int dy = (action == 1) - (action == 0);
    env->x += dx;
    env->y += dy;
    float reward = -0.01f;
    float done = 0.0f;
    if (env->x < 0 || env->x >= 12 || env->y < 0 || env->y >= 12) {
        reward = -1.5f;
        done = 1.0f;
    } else if (env->x == env->food_x && env->y == env->food_y) {
        reward = 2.5f;
    }
    env->tick++;
    if (env->tick >= 120) done = 1.0f;
    if (env->agent.rewards) env->agent.rewards[0] = reward;
    if (env->agent.terminals) env->agent.terminals[0] = done;
}

void puf_render(Env* env) { (void)env; }
void puf_close(Env* env) { (void)env; }
"#.to_string(),
        EnvKind::Cartpole => r#"// Exported from Recodeing RL Studio (PufferLib pufferenv.h compatible)
#include "pufferenv_shim.h"

struct Env {
    Agent agent;
    float x;
    float x_dot;
    float theta;
    float theta_dot;
    int tick;
};

void puf_init(Env* env, Dict* kwargs) {
    (void)kwargs;
    memset(env, 0, sizeof(*env));
}

void puf_reset(Env* env) {
    env->x = 0.0f;
    env->x_dot = 0.0f;
    env->theta = 0.02f;
    env->theta_dot = 0.0f;
    env->tick = 0;
}

void puf_step(Env* env) {
    int action = env->agent.actions ? (int)env->agent.actions[0] : 0;
    float force = action == 1 ? 10.0f : -10.0f;
    float cost = cosf(env->theta);
    float sint = sinf(env->theta);
    float temp = (force + 0.05f * env->theta_dot * env->theta_dot * sint) / 1.1f;
    float thetaacc = (9.8f * sint - cost * temp) / (0.5f * (4.0f / 3.0f - 0.1f * cost * cost / 1.1f));
    float xacc = temp - 0.05f * thetaacc * cost / 1.1f;
    env->x += 0.02f * env->x_dot;
    env->x_dot += 0.02f * xacc;
    env->theta += 0.02f * env->theta_dot;
    env->theta_dot += 0.02f * thetaacc;
    env->tick++;
    int failed = fabsf(env->x) > 2.4f || fabsf(env->theta) > 0.2095f;
    if (env->agent.rewards) env->agent.rewards[0] = failed ? -1.0f : 1.0f;
    if (env->agent.terminals) env->agent.terminals[0] = (failed || env->tick >= 200) ? 1.0f : 0.0f;
}

void puf_render(Env* env) { (void)env; }
void puf_close(Env* env) { (void)env; }
"#.to_string(),
        EnvKind::GridForager => r#"// Exported from Recodeing RL Studio (PufferLib pufferenv.h compatible)
#include "pufferenv_shim.h"

struct Env {
    Agent agent;
    int x;
    int y;
    int key_x;
    int key_y;
    int chest_x;
    int chest_y;
    int has_key;
    int tick;
};

void puf_init(Env* env, Dict* kwargs) {
    (void)kwargs;
    memset(env, 0, sizeof(*env));
    env->chest_x = 8;
    env->chest_y = 1;
}

void puf_reset(Env* env) {
    env->x = 1;
    env->y = 8;
    env->key_x = 2;
    env->key_y = 2;
    env->has_key = 0;
    env->tick = 0;
}

void puf_step(Env* env) {
    int action = env->agent.actions ? (int)env->agent.actions[0] : 0;
    int dx = (action == 3) - (action == 2);
    int dy = (action == 1) - (action == 0);
    env->x += dx;
    env->y += dy;
    if (env->x < 0) env->x = 0;
    if (env->x > 9) env->x = 9;
    if (env->y < 0) env->y = 0;
    if (env->y > 9) env->y = 9;
    float reward = -0.02f;
    float done = 0.0f;
    if (!env->has_key && env->x == env->key_x && env->y == env->key_y) {
        env->has_key = 1;
        reward += 2.0f;
    }
    if (env->has_key && env->x == env->chest_x && env->y == env->chest_y) {
        reward += 5.0f;
        done = 1.0f;
    }
    env->tick++;
    if (env->tick >= 96) done = 1.0f;
    if (env->agent.rewards) env->agent.rewards[0] = reward;
    if (env->agent.terminals) env->agent.terminals[0] = done;
}

void puf_render(Env* env) { (void)env; }
void puf_close(Env* env) { (void)env; }
"#.to_string(),
    }
}

fn export_and_compile_check(project: &Path, kind: EnvKind) -> Result<CExportInfo, String> {
    let dir: PathBuf = project.join(".recode").join("rl");
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let shim_path = dir.join("pufferenv_shim.h");
    let c_path = dir.join(format!("{}_env.c", kind.id()));
    fs::write(&shim_path, generate_pufferenv_shim_h()).map_err(|err| err.to_string())?;
    fs::write(&c_path, generate_env_c_source(kind)).map_err(|err| err.to_string())?;

    let (compiled_ok, compiler_output) = if let Ok(cc_bin) = which::which("cc") {
        let out = Command::new(cc_bin)
            .arg("-O2")
            .arg("-Wall")
            .arg("-Wextra")
            .arg("-fsyntax-only")
            .arg(&c_path)
            .stdin(Stdio::null())
            .output();
        match out {
            Ok(res) => {
                let stderr = String::from_utf8_lossy(&res.stderr).trim().to_string();
                let ok = res.status.success();
                let msg = if ok {
                    "cc -O2 -Wall -Wextra -fsyntax-only passed cleanly (0 errors)".to_string()
                } else if stderr.is_empty() {
                    format!("Compiler exited with status {:?}", res.status.code())
                } else {
                    stderr.chars().take(400).collect()
                };
                (ok, msg)
            }
            Err(err) => (false, format!("Failed running cc: {err}")),
        }
    } else {
        (false, "C compiler `cc` not found on PATH".to_string())
    };

    Ok(CExportInfo {
        env_id: kind.id().to_string(),
        c_path: c_path.display().to_string(),
        shim_path: shim_path.display().to_string(),
        compiled_ok,
        compiler_output,
    })
}

pub(crate) async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    json_response(&state, StatusCode::OK, state.rl_manager.status_json())
}

#[derive(Debug, Deserialize)]
struct StartRequest {
    #[serde(default)]
    env_id: Option<String>,
    #[serde(default)]
    lr: Option<f64>,
    #[serde(default)]
    gamma: Option<f64>,
    #[serde(default)]
    ent_coef: Option<f64>,
    #[serde(default)]
    clip_coef: Option<f64>,
    #[serde(default)]
    num_envs: Option<usize>,
    #[serde(default)]
    reset: Option<bool>,
}

pub(crate) async fn start_training(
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
        StartRequest {
            env_id: None,
            lr: None,
            gamma: None,
            ent_coef: None,
            clip_coef: None,
            num_envs: None,
            reset: Some(false),
        }
    } else {
        let Ok(parsed) = serde_json::from_slice::<StartRequest>(&body) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Malformed JSON request." }),
            );
        };
        parsed
    };

    let (cur_kind, mut hp) = {
        let Ok(st) = state.rl_manager.inner.lock() else {
            return status_response(&state, StatusCode::INTERNAL_SERVER_ERROR);
        };
        (st.env_kind, st.hp.clone())
    };
    let kind = if let Some(ref raw_id) = req.env_id {
        let Some(k) = EnvKind::from_str(raw_id) else {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid_env", "message": "Unknown RL environment." }),
            );
        };
        k
    } else {
        cur_kind
    };
    if let Some(v) = req.lr {
        hp.lr = v;
    }
    if let Some(v) = req.gamma {
        hp.gamma = v;
    }
    if let Some(v) = req.ent_coef {
        hp.ent_coef = v;
    }
    if let Some(v) = req.clip_coef {
        hp.clip_coef = v;
    }
    if let Some(v) = req.num_envs {
        hp.num_envs = v;
    }
    state
        .rl_manager
        .start_training(kind, hp, req.reset.unwrap_or(false));

    json_response(&state, StatusCode::OK, state.rl_manager.status_json())
}

#[derive(Debug, Deserialize)]
struct ControlRequest {
    action: String,
    #[serde(default)]
    env_id: Option<String>,
}

pub(crate) async fn control(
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
    let Ok(req) = serde_json::from_slice::<ControlRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid control payload." }),
        );
    };

    match req.action.trim().to_ascii_lowercase().as_str() {
        "pause" => {
            state.rl_manager.pause_flag.store(true, Ordering::SeqCst);
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                st.paused = true;
            }
        }
        "resume" => {
            state.rl_manager.pause_flag.store(false, Ordering::SeqCst);
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                st.paused = false;
            }
        }
        "stop" => {
            state.rl_manager.stop_worker();
        }
        "reset" => {
            state.rl_manager.stop_worker();
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                let kind = st.env_kind;
                st.total_steps = 0;
                st.sps = 0;
                st.episodes = 0;
                st.best_return = 0.0;
                st.mean_return = 0.0;
                st.history.clear();
                st.preview_env = SimEnv::new(kind, 42);
                st.preview_policy = ActorCriticMlp::new(kind.obs_dim(), kind.act_dim(), 42);
            }
        }
        "takeover" => {
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                st.takeover = true;
            }
        }
        "release" => {
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                st.takeover = false;
            }
        }
        "select" => {
            let Some(raw_id) = req.env_id.as_deref() else {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "bad_request", "message": "env_id required for select." }),
                );
            };
            let Some(kind) = EnvKind::from_str(raw_id) else {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "invalid_env", "message": "Unknown RL environment." }),
                );
            };
            state.rl_manager.stop_worker();
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                st.env_kind = kind;
                st.takeover = false;
                st.total_steps = 0;
                st.sps = 0;
                st.episodes = 0;
                st.best_return = 0.0;
                st.mean_return = 0.0;
                st.history.clear();
                st.preview_env = SimEnv::new(kind, 42);
                st.preview_policy = ActorCriticMlp::new(kind.obs_dim(), kind.act_dim(), 42);
            }
        }
        _ => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Unsupported control action." }),
            );
        }
    }

    json_response(&state, StatusCode::OK, state.rl_manager.status_json())
}

#[derive(Debug, Deserialize)]
struct StepRequest {
    action: usize,
}

pub(crate) async fn manual_step(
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
    let Ok(req) = serde_json::from_slice::<StepRequest>(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid step payload." }),
        );
    };

    if let Ok(mut st) = state.rl_manager.inner.lock() {
        st.takeover = true;
        let (rew, done) = st.preview_env.step(req.action);
        if st.preview_env.ep_return > st.best_return {
            st.best_return = (st.preview_env.ep_return * 100.0).round() / 100.0;
        }
        st.mean_return = (f64::from(rew) * 100.0).round() / 100.0;
        if done {
            st.episodes += 1;
            st.preview_env.reset();
        }
    }
    json_response(&state, StatusCode::OK, state.rl_manager.status_json())
}

#[derive(Debug, Deserialize)]
struct ExportCRequest {
    #[serde(default)]
    env_id: Option<String>,
}

pub(crate) async fn export_c(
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
    let req_env = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<ExportCRequest>(&body)
            .ok()
            .and_then(|r| r.env_id)
    };
    let kind = if let Some(ref raw) = req_env {
        EnvKind::from_str(raw).unwrap_or(EnvKind::WarehouseDrones)
    } else {
        state
            .rl_manager
            .inner
            .lock()
            .map(|st| st.env_kind)
            .unwrap_or(EnvKind::WarehouseDrones)
    };

    let project = state.current_project();
    let res = tokio::task::spawn_blocking(move || export_and_compile_check(&project, kind)).await;
    match res {
        Ok(Ok(info)) => {
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                st.last_c_export = Some(info.clone());
            }
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "export": info,
                    "status": state.rl_manager.status_json(),
                }),
            )
        }
        Ok(Err(msg)) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "export_failed", "message": msg }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "export_failed", "message": "Export worker failed." }),
        ),
    }
}

pub(crate) async fn autotune(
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
    let req_env = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<ExportCRequest>(&body)
            .ok()
            .and_then(|r| r.env_id)
    };
    let kind = if let Some(ref raw) = req_env {
        EnvKind::from_str(raw).unwrap_or(EnvKind::WarehouseDrones)
    } else {
        state
            .rl_manager
            .inner
            .lock()
            .map(|st| st.env_kind)
            .unwrap_or(EnvKind::WarehouseDrones)
    };

    let specs = [
        ParamSpec {
            name: "lr",
            space: SpaceType::Log,
            min: 2e-4,
            max: 8e-3,
            is_integer: false,
        },
        ParamSpec {
            name: "gamma",
            space: SpaceType::Logit,
            min: 0.90,
            max: 0.992,
            is_integer: false,
        },
        ParamSpec {
            name: "ent_coef",
            space: SpaceType::Log,
            min: 2e-3,
            max: 8e-2,
            is_integer: false,
        },
        ParamSpec {
            name: "clip_coef",
            space: SpaceType::Linear,
            min: 0.10,
            max: 0.35,
            is_integer: false,
        },
    ];

    let sweep_result =
        tokio::task::spawn_blocking(move || -> (Vec<ProteinTrial>, PpoHyperparams, String) {
            let mut seed_rng = Rng(0x706F_7461_746F_u64);
            let trials =
                protein_api::run_generic_sweep(&specs, &[], 6, 0x5050_4F01, |params, tid| {
                    let hp = PpoHyperparams {
                        lr: params[0],
                        gamma: params[1],
                        ent_coef: params[2],
                        clip_coef: params[3],
                        num_envs: 16,
                    };
                    let t0 = Instant::now();
                    let mut pol =
                        ActorCriticMlp::new(kind.obs_dim(), kind.act_dim(), tid as u64 * 71);
                    let mut envs: Vec<SimEnv> = (0..16)
                        .map(|i| SimEnv::new(kind, (i + tid) as u64 * 29))
                        .collect();
                    let mut returns = VecDeque::with_capacity(32);
                    let mut best = f64::NEG_INFINITY;
                    let mut eps = 0_u64;
                    for _ in 0..8 {
                        let _ = run_rollout_epoch(
                            &mut pol,
                            &mut envs,
                            &hp,
                            &mut seed_rng,
                            &mut returns,
                            &mut best,
                            &mut eps,
                        );
                    }
                    let mean_ret = if returns.is_empty() {
                        best.max(-1.0)
                    } else {
                        returns.iter().sum::<f64>() / (returns.len() as f64)
                    };
                    let cost_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    (
                        format!("PPO #{tid} · lr {:.4}", hp.lr),
                        (mean_ret * 100.0).round() / 100.0,
                        cost_ms.max(0.5),
                    )
                });

            let pareto = protein_api::compute_pareto_indices(&trials);
            let best_trial = pareto
                .last()
                .and_then(|&i| trials.get(i))
                .or_else(|| trials.first())
                .cloned();

            let tuned_hp = if let Some(ref b) = best_trial {
                PpoHyperparams {
                    lr: (b.params.first().copied().unwrap_or(0.0025) * 10000.0).round() / 10000.0,
                    gamma: (b.params.get(1).copied().unwrap_or(0.96) * 1000.0).round() / 1000.0,
                    ent_coef: (b.params.get(2).copied().unwrap_or(0.02) * 10000.0).round()
                        / 10000.0,
                    clip_coef: (b.params.get(3).copied().unwrap_or(0.20) * 100.0).round() / 100.0,
                    num_envs: 32,
                }
            } else {
                PpoHyperparams::default()
            };

            let summary = best_trial.as_ref().map_or_else(
                || "Protein sweep finished.".to_string(),
                |b| {
                    format!(
                        "Protein Auto-Tune picked lr={}, γ={}, ent={}, clip={} (return {:.2})",
                        tuned_hp.lr, tuned_hp.gamma, tuned_hp.ent_coef, tuned_hp.clip_coef, b.score
                    )
                },
            );
            (trials, tuned_hp, summary)
        })
        .await;

    match sweep_result {
        Ok((trials, tuned_hp, summary)) => {
            let pareto_count = protein_api::compute_pareto_indices(&trials).len();
            if let Ok(mut st) = state.rl_manager.inner.lock() {
                st.hp = tuned_hp.clone();
                st.last_autotune_summary = Some(summary.clone());
            }
            json_response(
                &state,
                StatusCode::OK,
                json!({
                    "summary": summary,
                    "pareto_count": pareto_count,
                    "hyperparams": tuned_hp,
                    "trials": trials,
                    "status": state.rl_manager.status_json(),
                }),
            )
        }
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "autotune_failed", "message": "Protein Auto-Tune worker failed." }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectorized_rollouts_advance_without_nan() {
        let hp = PpoHyperparams::default();
        let mut pol =
            ActorCriticMlp::new(EnvKind::Cartpole.obs_dim(), EnvKind::Cartpole.act_dim(), 7);
        let mut envs: Vec<SimEnv> = (0..8)
            .map(|i| SimEnv::new(EnvKind::Cartpole, i as u64 + 1))
            .collect();
        let mut rng = Rng(123);
        let mut returns = VecDeque::new();
        let mut best = f64::NEG_INFINITY;
        let mut eps = 0_u64;
        let (pi, vl, ent, steps) = run_rollout_epoch(
            &mut pol,
            &mut envs,
            &hp,
            &mut rng,
            &mut returns,
            &mut best,
            &mut eps,
        );
        assert_eq!(steps, 8 * ROLLOUT_HORIZON as u64);
        assert!(pi.is_finite() && vl.is_finite() && ent.is_finite());
    }
}
