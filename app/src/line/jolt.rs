//! 状态变化后的「反馈动效」：让绳上的卡片动一下。
//!
//! 两套语义（设计稿 `design/clipline-rope/feedback-motion.html`）：
//! - **A `Row`「拨一下绳」**：换一批（点类型胶囊 / 点分类胶囊 / 再点一次取消）。
//!   整排卡片从左到右错开 18ms，横移 10px、衰减摆动，单卡 0.55s、整排 ≤0.68s。
//! - **B `Single(id)`「捏一下」**：稿纸里保存成功。只让被改的那张卡横移 7px、0.45s。
//!
//! 为什么只能是横移 + 微抬：GPUI 0.3.12 的 `Style` 没有变换字段，卡片转不了角度，
//! 能真实改的只有绝对定位的 `left / top`。所以「晃」= 夹子带着卡沿绳左右滑，
//! 这比旋转更像纸条被拨动。
//!
//! 互斥（同一张卡同一时刻只能有一套位移在写 left/top）：
//! - 起 A 之前先 `wind.stop()` —— 风动也写横移；
//! - 正在落绳（`drop_in`）或正被右键拖拽的卡不参与 A，由渲染层跳过；
//! - B 与 A 并存时，B 只覆盖它那一张卡的横移，其余卡继续 A（两套状态分开存）。
//!
//! 全部参数都是「时间的纯函数」，掉帧不会算出怪位移；每帧只写一张固定长度的小表，
//! 到点显式清零并让调用方停帧（静态零重绘）。

use std::f32::consts::PI;
use std::time::Instant;

// ── A「拨一下绳」参数（与设计稿参数表一字不差）──────────────
/// 横移振幅（逻辑像素）。
const ROW_AMP: f32 = 10.0;
/// 摆动周期（秒）。
const ROW_PERIOD: f32 = 0.30;
/// 初始相位（弧度）：−0.6 让第一帧就已经偏出 5.6px，点下去立刻有反应。
const ROW_PHASE: f32 = -0.6;
/// 衰减率（1/秒）。
const ROW_DECAY: f32 = 5.5;
/// 卡片之间错开的时间（秒）：越靠右越晚，才是「扫过去」而不是整排一起抖。
const ROW_STAGGER: f32 = 0.018;
/// 抬起上限（逻辑像素）。
const ROW_LIFT: f32 = 3.2;
/// 整排硬停时长（秒）：超过这个数一律清零，保证「0.68s 内一定静止」。
const ROW_TOTAL: f32 = 0.68;

// ── B「捏一下」参数 ─────────────────────────────────────
/// 横移振幅（逻辑像素）：比 A 小一号，单张近距离看已经够清楚。
const SINGLE_AMP: f32 = 7.0;
/// 摆动周期（秒）。
const SINGLE_PERIOD: f32 = 0.26;
/// 初始相位（弧度）。
const SINGLE_PHASE: f32 = -0.9;
/// 衰减率（1/秒）。
const SINGLE_DECAY: f32 = 6.5;
/// 抬起上限（逻辑像素）。
const SINGLE_LIFT: f32 = 2.4;
/// 单卡时长（秒）。
const SINGLE_TOTAL: f32 = 0.45;

/// 横移夹紧（逻辑像素）：卡片 180 宽、间隙 10，超过 11 就会明显压到邻卡。
const MAX_OFFSET: f32 = 11.0;

// ── 减少动效 ─────────────────────────────────────────
/// 「减少动效」时 A 的抬起量（逻辑像素）：不横移，只抬一下。
const REDUCED_LIFT: f32 = 3.0;
/// 「减少动效」时 A 的时长（秒）：单个平缓半波。
const REDUCED_TOTAL: f32 = 0.18;

/// 当前有没有反馈动效在跑。
pub(super) struct Jolt {
    /// A 的起点；None = 此刻没有 A。
    row_start: Option<Instant>,
    /// B 的目标卡 id 与起点；None = 此刻没有 B。
    single: Option<(u64, Instant)>,
    /// A 的每张卡（按本页渲染槽位）的横移，正=向右。
    offsets: Vec<f32>,
    /// A 的每张卡的纵向位移，负=抬起。
    lifts: Vec<f32>,
    /// B 的目标卡横移。
    single_dx: f32,
    /// B 的目标卡纵向位移。
    single_dy: f32,
    /// 本次是否走「减少动效」。
    reduced: bool,
}

impl Jolt {
    /// 建一个静止状态；容量按「一屏张数 × 2 + 余量」预分配，动画期间不再扩容。
    pub(super) fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            row_start: None,
            single: None,
            offsets: vec![0.0; capacity],
            lifts: vec![0.0; capacity],
            single_dx: 0.0,
            single_dy: 0.0,
            reduced: false,
        }
    }

    /// 起一次 A：整排「拨一下绳」。
    pub(super) fn begin_row(&mut self, reduced: bool, slots: usize) {
        self.reduced = reduced;
        self.row_start = Some(Instant::now());
        if self.offsets.len() < slots {
            self.offsets.resize(slots, 0.0);
            self.lifts.resize(slots, 0.0);
        }
        self.clear_row();
    }

    /// 起一次 B：只动 `id` 那一张。减少动效时卡片不动（只剩稿纸回弹）。
    pub(super) fn begin_single(&mut self, id: u64, reduced: bool) {
        self.reduced = reduced;
        if reduced {
            self.single = None;
            self.single_dx = 0.0;
            self.single_dy = 0.0;
            return;
        }
        self.single = Some((id, Instant::now()));
        // 起点这一帧就取到初值：避免第一帧读到上一轮的残值。
        let (dx, dy) = single_pulse(0.0);
        self.single_dx = dx;
        self.single_dy = dy;
    }

    /// 是否还有动效在跑：调用方据此决定要不要继续约下一帧。
    pub(super) fn active(&self) -> bool {
        self.row_start.is_some() || self.single.is_some()
    }

    /// 第 `slot` 张卡（本次动效的渲染槽位）、内容 id 为 `id` 的那张卡此刻该偏移多少。
    ///
    /// 返回 `(dx, dy)`：`dx` 正=向右，`dy` 负=抬起。B 命中这张卡时覆盖 A 的位移。
    pub(super) fn delta(&self, slot: usize, id: u64) -> (f32, f32) {
        let mut dx = self.offsets.get(slot).copied().unwrap_or(0.0);
        let mut dy = self.lifts.get(slot).copied().unwrap_or(0.0);
        if let Some((target, _)) = self.single {
            if target == id {
                dx = self.single_dx;
                dy = self.single_dy;
            }
        }
        (dx, dy)
    }

    /// 按真实经过时间推进一帧；返回是否还在动（false 时已清零，调用方停帧）。
    pub(super) fn settle(&mut self) -> bool {
        let row_t = self
            .row_start
            .map(|start| start.elapsed().as_secs_f32())
            .unwrap_or(0.0);
        let single_t = self
            .single
            .map(|(_, start)| start.elapsed().as_secs_f32())
            .unwrap_or(0.0);
        self.apply(row_t, single_t)
    }

    /// 把「已经过去多少秒」当参数推进（单测直接喂时间，不依赖真实时钟）。
    fn apply(&mut self, row_t: f32, single_t: f32) -> bool {
        let mut active = false;
        if self.row_start.is_some() {
            let total = if self.reduced { REDUCED_TOTAL } else { ROW_TOTAL };
            if row_t >= total {
                // 到点：停这一次 A，位移清零（静态零重绘的硬要求）。
                self.row_start = None;
                self.clear_row();
            } else {
                active = true;
                for slot in 0..self.offsets.len() {
                    let (dx, dy) = row_pulse(row_t, slot, self.reduced);
                    self.offsets[slot] = dx;
                    self.lifts[slot] = dy;
                }
            }
        }
        if self.single.is_some() {
            if single_t >= SINGLE_TOTAL {
                self.single = None;
                self.single_dx = 0.0;
                self.single_dy = 0.0;
            } else {
                active = true;
                let (dx, dy) = single_pulse(single_t);
                self.single_dx = dx;
                self.single_dy = dy;
            }
        }
        active
    }

    /// A 的位移表清零。
    fn clear_row(&mut self) {
        for offset in &mut self.offsets {
            *offset = 0.0;
        }
        for lift in &mut self.lifts {
            *lift = 0.0;
        }
    }
}

/// A 的单卡位移：`dx = AMP·env·sin(2π·ti/T + φ)`，`env = e^(−DECAY·ti)`，`ti = t − STAGGER·i`；
/// 抬起 `dy = −LIFT·|dx|/AMP`（横得越远抬得越高，阴影跟着深）。
///
/// 减少动效时退回「只抬不横移」的单个半波（沿用风动的 reduced 口径）。
fn row_pulse(t: f32, slot: usize, reduced: bool) -> (f32, f32) {
    if reduced {
        let p = (t / REDUCED_TOTAL).clamp(0.0, 1.0);
        return (0.0, -(REDUCED_LIFT * (PI * p).sin()));
    }
    let ti = t - ROW_STAGGER * slot as f32;
    // 还没轮到自己（错开期间）：保持静止，不做「先到 0 再突然起摆」。
    // 注意是 `< 0`：ti = 0 这一帧必须已经偏出（相位 −0.6 就是为它选的），否则点下去头一两帧看着没动。
    if ti < 0.0 {
        return (0.0, 0.0);
    }
    let env = (-ROW_DECAY * ti).exp();
    let dx = (ROW_AMP * env * (2.0 * PI * ti / ROW_PERIOD + ROW_PHASE).sin())
        .clamp(-MAX_OFFSET, MAX_OFFSET);
    let dy = -ROW_LIFT * dx.abs() / ROW_AMP;
    (dx, dy)
}

/// B 的单卡位移：与 A 同一条公式，只是参数小一号、没有错开。
fn single_pulse(t: f32) -> (f32, f32) {
    let env = (-SINGLE_DECAY * t).exp();
    let dx = (SINGLE_AMP * env * (2.0 * PI * t / SINGLE_PERIOD + SINGLE_PHASE).sin())
        .clamp(-MAX_OFFSET, MAX_OFFSET);
    let dy = -SINGLE_LIFT * dx.abs() / SINGLE_AMP;
    (dx, dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一帧 16ms 地跑到动效结束，返回用过的总秒数（用于断言「多久内一定静止」）。
    fn run_until_done(jolt: &mut Jolt, row_len: usize) -> (f32, Vec<Vec<(f32, f32)>>) {
        let mut t = 0.0;
        let mut samples: Vec<Vec<(f32, f32)>> = Vec::new();
        while t < 2.0 {
            let active = jolt.apply(t, t);
            samples.push((0..row_len).map(|slot| jolt.delta(slot, 0)).collect());
            if !active {
                break;
            }
            t += 0.016;
        }
        (t, samples)
    }

    /// ① 走完必须全归零：否则「静态零重绘」破功（上一帧的残值会一直画着）。
    #[test]
    fn settles_to_zero() {
        let mut jolt = Jolt::new(8);
        jolt.begin_row(false, 8);
        let (used, _) = run_until_done(&mut jolt, 8);
        assert!(!jolt.active(), "A 应该在 {ROW_TOTAL}s 内停");
        assert!(used <= ROW_TOTAL + 0.032, "A 实际跑了 {used:.2}s");
        for slot in 0..8 {
            assert_eq!(jolt.delta(slot, 0), (0.0, 0.0), "slot{slot} 没归零");
        }

        let mut jolt = Jolt::new(8);
        jolt.begin_single(42, false);
        let mut t = 0.0;
        while t < 2.0 {
            if !jolt.apply(0.0, t) {
                break;
            }
            t += 0.016;
        }
        assert!(!jolt.active(), "B 应该在 {SINGLE_TOTAL}s 内停");
        assert_eq!(jolt.delta(0, 42), (0.0, 0.0));
    }

    /// ② 相邻卡的最大相对位移 < 10px：超过就会明显压到邻卡。
    #[test]
    fn adjacent_cards_never_overlap() {
        let mut jolt = Jolt::new(8);
        jolt.begin_row(false, 8);
        let (_, samples) = run_until_done(&mut jolt, 8);
        let mut worst = 0.0f32;
        for frame in &samples {
            for pair in frame.windows(2) {
                worst = worst.max((pair[0].0 - pair[1].0).abs());
            }
        }
        assert!(worst < 10.0, "相邻卡最大相对位移 {worst:.2}px，应该 < 10px");
    }

    /// ③ 「减少动效」时 A 只抬不横移，B 干脆不动卡片。
    #[test]
    fn reduced_motion_has_no_sideways_motion() {
        let mut jolt = Jolt::new(8);
        jolt.begin_row(true, 8);
        let mut lifted = false;
        let mut t = 0.0;
        while t < 1.0 {
            if !jolt.apply(t, 0.0) {
                break;
            }
            for slot in 0..8 {
                let (dx, dy) = jolt.delta(slot, 0);
                assert_eq!(dx, 0.0, "reduced 下不应横移（slot{slot}）");
                if dy < -0.1 {
                    lifted = true;
                }
            }
            t += 0.016;
        }
        assert!(lifted, "reduced 下 A 仍应抬起一点");

        let mut jolt = Jolt::new(8);
        jolt.begin_single(7, true);
        assert!(!jolt.active(), "reduced 下 B 不动卡片");
        assert_eq!(jolt.delta(0, 7), (0.0, 0.0));
    }

    /// ④ 整排最晚 0.68s 静下来，且第一帧就已经有位移（起手不给空帧）。
    #[test]
    fn row_moves_immediately_and_quiets_by_068() {
        let mut jolt = Jolt::new(8);
        jolt.begin_row(false, 8);
        jolt.apply(0.0, 0.0);
        let first = jolt.delta(0, 0).0;
        assert!(first < -5.0, "第一帧就该偏出 5px 以上，实际 {first:.2}px");

        let mut t = 0.0;
        while t < ROW_TOTAL {
            jolt.apply(t, 0.0);
            t += 0.016;
        }
        assert!(!jolt.apply(ROW_TOTAL, 0.0), "0.68s 后必须已经停");
        for slot in 0..8 {
            assert_eq!(jolt.delta(slot, 0), (0.0, 0.0));
        }
    }

    /// ⑤ B 只动目标那一张，其他卡片的位移必须是 0。
    #[test]
    fn single_moves_only_the_target_card() {
        let mut jolt = Jolt::new(8);
        jolt.begin_single(99, false);
        jolt.apply(0.0, 0.0);
        let moved = (0..8).filter(|slot| jolt.delta(*slot, 99).0.abs() > 1.0).count();
        assert!(moved > 0, "目标卡应该动起来");
        for slot in 0..8 {
            assert_eq!(jolt.delta(slot, 1234), (0.0, 0.0), "slot{slot} 不是目标却被动了");
        }
        // 横移夹紧：任何时刻都不超过 ±11px。
        let mut t = 0.0;
        while t < SINGLE_TOTAL {
            jolt.apply(0.0, t);
            assert!(jolt.delta(0, 99).0.abs() <= MAX_OFFSET);
            t += 0.004;
        }
    }
}
