use std::collections::{HashMap, HashSet};

use rand::Rng;
use serde::{Deserialize, Serialize};

pub const MIN_HOLD_MS: u64 = 100;
pub const MAX_HOLD_MS: u64 = 30_000;
pub const DEFAULT_HOLD_MS: u64 = 3_000;
pub const TREMOR_RADIUS_PX: f64 = 1.4;
const MOVE_RESERVE_MS: u64 = 260;

#[derive(Debug, Clone, PartialEq)]
pub enum TypingAction {
    Char(char),
    Backspace,
}

#[derive(Debug, Clone)]
pub struct TypingStep {
    pub delay_ms: u64,
    pub action: TypingAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TremorMove {
    pub at_ms: u64,
    pub dx: f64,
    pub dy: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldPlan {
    pub settle_ms: u64,
    pub hold_ms: u64,
    pub moves: Vec<TremorMove>,
}

struct QwertyLayout {
    pos: HashMap<char, (usize, usize)>,
    grid: Vec<Vec<char>>,
}

impl QwertyLayout {
    fn new() -> Self {
        let grid: Vec<Vec<char>> = vec![
            "`1234567890-=".chars().collect(),
            "qwertyuiop[]\\".chars().collect(),
            "asdfghjkl;'".chars().collect(),
            "zxcvbnm,./".chars().collect(),
        ];
        let mut pos = HashMap::new();
        for (r, row) in grid.iter().enumerate() {
            for (c, &ch) in row.iter().enumerate() {
                pos.insert(ch, (r, c));
            }
        }
        Self { pos, grid }
    }

    fn neighbors(&self, ch: char) -> Vec<char> {
        let lower = ch.to_ascii_lowercase();
        let Some(&(r, c)) = self.pos.get(&lower) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for dr in -1i32..=1 {
            for dc in -1i32..=1 {
                if dr == 0 && dc == 0 {
                    continue;
                }
                let nr = r as i32 + dr;
                let nc = c as i32 + dc;
                if nr >= 0 && (nr as usize) < self.grid.len() {
                    let row = &self.grid[nr as usize];
                    if nc >= 0 && (nc as usize) < row.len() {
                        out.push(row[nc as usize]);
                    }
                }
            }
        }
        out
    }
}

/// Generate a sequence of realistic human keystrokes with natural cadence and occasional neighbor typos.
pub fn plan_human_typing(text: &str, wpm: Option<f64>) -> Vec<TypingStep> {
    let mut rng = rand::thread_rng();
    let layout = QwertyLayout::new();
    let base_wpm = wpm.unwrap_or(75.0).clamp(25.0, 140.0);
    let base_char_ms = 60_000.0 / (base_wpm * 5.0);
    let common_digraphs: HashSet<&str> = ["th", "he", "in", "er", "an", "re", "on", "en", "at", "ou"]
        .into_iter()
        .collect();

    let chars: Vec<char> = text.chars().collect();
    let mut steps = Vec::with_capacity(chars.len() + 8);
    let mut prev: Option<char> = None;

    for &ch in &chars {
        let mut factor = rng.gen_range(0.75..1.35);
        if ch == ' ' {
            factor *= 1.35;
        } else if ch.is_ascii_uppercase() || !ch.is_ascii_alphanumeric() {
            factor *= 1.25;
        }
        if let Some(p) = prev {
            let pair: String = [p.to_ascii_lowercase(), ch.to_ascii_lowercase()]
                .into_iter()
                .collect();
            if common_digraphs.contains(pair.as_str()) {
                factor *= 0.72;
            }
        }

        // Occasional realistic typo followed by correction
        if ch.is_ascii_alphabetic() && rng.gen_bool(0.025) {
            let nbrs = layout.neighbors(ch);
            if !nbrs.is_empty() {
                let wrong = nbrs[rng.gen_range(0..nbrs.len())];
                steps.push(TypingStep {
                    delay_ms: ((base_char_ms * factor) as u64).max(20),
                    action: TypingAction::Char(wrong),
                });
                steps.push(TypingStep {
                    delay_ms: rng.gen_range(120..260),
                    action: TypingAction::Backspace,
                });
            }
        }

        steps.push(TypingStep {
            delay_ms: ((base_char_ms * factor) as u64).max(22),
            action: TypingAction::Char(ch),
        });
        prev = Some(ch);
    }

    steps
}

/// Plan a press-and-hold gesture with sub-pixel micro-tremors and natural duration variance.
pub fn plan_human_hold(requested_ms: u64) -> HoldPlan {
    let mut rng = rand::thread_rng();
    let clamped = requested_ms.clamp(MIN_HOLD_MS, MAX_HOLD_MS);
    let settle_ms = rng.gen_range(90..260);
    let hold_ms = ((clamped as f64) * rng.gen_range(1.02..1.09) + rng.gen_range(0.0..45.0))
        .round() as u64;

    let mut moves = Vec::new();
    let (mut x, mut y) = (0.0_f64, 0.0_f64);
    let mut at: f64 = rng.gen_range(70.0..260.0);
    while (at as u64) + MOVE_RESERVE_MS <= hold_ms {
        let heading = rng.gen_range(0.0..std::f64::consts::TAU);
        let step = rng.gen_range(0.35..1.1);
        let mut nx = x * 0.55 + heading.cos() * step;
        let mut ny = y * 0.55 + heading.sin() * step;
        let reach = nx.hypot(ny);
        if reach > TREMOR_RADIUS_PX {
            let scale = TREMOR_RADIUS_PX * rng.gen_range(0.85..1.0) / reach;
            nx *= scale;
            ny *= scale;
        }
        moves.push(TremorMove {
            at_ms: at.round() as u64,
            dx: (nx * 100.0).round() / 100.0,
            dy: (ny * 100.0).round() / 100.0,
        });
        x = nx;
        y = ny;
        at += rng.gen_range(160.0..340.0);
    }

    HoldPlan {
        settle_ms,
        hold_ms,
        moves,
    }
}

/// Plan smooth curved pointer coordinates from `(x0, y0)` to `(x1, y1)`.
pub fn plan_human_mouse_move(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<(i64, i64)> {
    let mut rng = rand::thread_rng();
    let dist = (x1 - x0).hypot(y1 - y0);
    let steps = ((dist / 25.0).round() as usize).clamp(6, 22);
    let ctrl_x = (x0 + x1) * 0.5 + rng.gen_range(-28.0..28.0);
    let ctrl_y = (y0 + y1) * 0.5 + rng.gen_range(-28.0..28.0);
    (1..=steps)
        .map(|i| {
            let t = i as f64 / steps as f64;
            let inv = 1.0 - t;
            let x = inv * inv * x0 + 2.0 * inv * t * ctrl_x + t * t * x1;
            let y = inv * inv * y0 + 2.0 * inv * t * ctrl_y + t * t * y1;
            (x.round() as i64, y.round() as i64)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_plan_never_undercuts_requested_ms_and_bounds_tremor() {
        let plan = plan_human_hold(2000);
        assert!(plan.hold_ms >= 2000);
        for mv in &plan.moves {
            assert!(mv.dx.hypot(mv.dy) <= TREMOR_RADIUS_PX + 0.02);
        }
    }

    #[test]
    fn typing_plan_produces_final_text_after_backspaces() {
        let target = "Hello World!";
        let steps = plan_human_typing(target, Some(80.0));
        let mut buf = String::new();
        for st in steps {
            match st.action {
                TypingAction::Char(c) => buf.push(c),
                TypingAction::Backspace => {
                    buf.pop();
                }
            }
        }
        assert_eq!(buf, target);
    }
}
