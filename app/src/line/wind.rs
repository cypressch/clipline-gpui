//! 晾衣绳卡片在平滑滚动时的「风动」：以位移为主、抬起为辅。
//!
//! 为什么只用位移：GPUI 0.3.12 的 `Style` 没有变换字段（只有 svg 图标能旋转），
//! 卡片本身转不了角度。能真实落地的只有「整卡横移 + 绳子随位移轻微起伏 +
//! 卡片抬起」，所以风感由三件事拼出来：
//! - **B 惯性拖尾**（默认）：滚动起手时卡片比整行慢半拍，整排位移不占防叠预算；
//! - **A 摆动**（默认，主体）：每卡 0.5rad 相位差、13px 往复 + 6px 上飘。
//!   包络用**全局时钟**：30ms 起手、整段滚动保持满幅、滚动一停才开始衰减——
//!   风是「跟着滚动走」的，不是在停下之后才登场的；
//! - **C 偶发阵风**（设置里可选）：按页号播种，命中时叠一次更大幅度的摆动；
//! - **D 纸张呼吸**（「减少动效」时唯一保留的）：不横移，只抬 2px。
//!
//! 所有项都必须在滚动结束那一刻**连续**（不能从 0 跳到满幅）：早先那份额外的
//! 「收尾波 + 回正」在 after=0 时是满幅，滚动停下的那一帧会硬跳 4–7px，
//! 看上去就像是「停下之后才突然开始颞」。现在收尾只靠包络衰减。
//!
//! 全部参数都是「时间的纯函数」，不对速度求导，掉帧也不会算出怪位移；
//! 每帧只写固定长度的小表，走到末尾显式清零并停掉动画循环（静态零重绘）。

use std::f32::consts::PI;

/// 卡片节距（逻辑像素）：卡片 180 + 间隙 20。
///
/// 间隙 20 = 幽灵纸右伸 9px + 11px 呼吸：多选卡叠两张纸边后也不挤（用户 2026-11-29
/// 先嫌 10px 挤、加宽到 28 后又嫌松，取中间这一档）。与渲染里所有 `PITCH * index` 同一份。
pub(super) const PITCH: f32 = 200.0;

/// 惯性拖尾的最大位移（逻辑像素）。
const TRAIL_AMP: f32 = 10.0;
/// 摆动振幅（逻辑像素）：这是「看得出在晃」的主力，必须够大。
const SWAY_AMP: f32 = 13.0;
/// 摆动周期（秒）：一个来回，能看见「去—回」两段。
const SWAY_PERIOD: f32 = 0.34;
/// 上下飘的振幅（逻辑像素）：竖直方向比横向更容易被眼睛抓住。
const BOB_AMP: f32 = 6.0;
/// 上下飘的周期（秒）。
const BOB_PERIOD: f32 = 0.42;
/// 单卡位移上限：卡片 180 宽、间距 10，超过这个数就会明显互相压住。
const MAX_OFFSET: f32 = 15.0;
/// 每张卡的启动延迟（秒）：越靠后越晚动，风才会「扫」过去。
/// **必须让最后一张在滚动结束前就动起来**（visible−1 张 × 本值 < scroll_duration 0.22s），
/// 否则右半边卡片的摆动只能发生在滚动停下之后，看起来就是「太后置」。
const CARD_DELAY: f32 = 0.012;
/// 摆动的起手加速时长（秒）：30ms 内从 0 拉到满幅，起手就跟得上滚动。
const SWAY_ATTACK: f32 = 0.03;
/// 滚动结束后摆动的衰减速率（1/秒）：约 0.2s 收住。
const SWAY_DECAY: f32 = 10.0;
/// 收尾波时长（秒）
/// ——现在不再单独叠收尾波，这个值只当「滚动结束后摆动衰减到可见以下」的窗口用，
/// 决定动画循环还要跑多少帧。
const TAIL: f32 = 0.25;
/// 每张卡的相位差（弧度）。
const PHASE: f32 = 0.5;
/// 偶发阵风的附加振幅（逻辑像素）。
const GUST_AMP: f32 = 12.0;
/// 「减少动效」时卡片抬起的高度（逻辑像素）。
const REDUCED_LIFT: f32 = 2.0;

/// 一个视图里的风动状态：每张卡的当前位移 + 抬起量。
pub(super) struct Wind {
    /// 每张卡的横向位移（逻辑像素，正=向右；0=正好在自己的格位）。
    offsets: Vec<f32>,
    /// 每张卡的纵向位移（逻辑像素，负=被风吹得抬起来）。
    lifts: Vec<f32>,
    /// 是否还在动：true 时渲染循环要继续预约下一帧。
    active: bool,
    /// 本次翻页的阵风强度（0 = 没抽中；1 = 抽中）。
    gust: f32,
    /// 本次是否走「减少动效」：只抬不横移。
    reduced: bool,
}

impl Wind {
    /// 建一个静止状态；容量按最多可见卡片数预分配，动画期间不再扩容。
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            offsets: vec![0.0; capacity.max(1)],
            lifts: vec![0.0; capacity.max(1)],
            active: false,
            gust: 0.0,
            reduced: false,
        }
    }

    /// 第 index 张卡现在该横向偏移多少。
    pub(super) fn dx(&self, index: usize) -> f32 {
        self.offsets.get(index).copied().unwrap_or(0.0)
    }

    /// 第 index 张卡现在该纵向偏移多少（负值 = 抬起）。
    pub(super) fn dy(&self, index: usize) -> f32 {
        self.lifts.get(index).copied().unwrap_or(0.0)
    }

    /// 开始一次翻页动作：重置计时基准、按页号决定这次有没有阵风。
    ///
    /// `slots` 是本次翻页里屏幕可能扫过的卡片槽位数（用 `slots_for` 算）：
    /// 一次平滑翻页要在两页之间平移一整屏，槽位不够时后一页的卡片取不到位移，
    /// 表现就是「只有第一页有风」。
    pub(super) fn begin(&mut self, page: usize, slots: usize, gust_enabled: bool, reduced: bool) {
        self.reduced = reduced;
        // 按页号播种：同一页每次翻过去表现一致，不是每帧随机。
        self.gust = if gust_enabled && page_strength(page) > 0.45 {
            1.0
        } else {
            0.0
        };
        self.active = true;
        // 槽位按需扩容：只在第一次翻到更远的页时分配一次，不在每帧分配。
        if self.offsets.len() < slots {
            self.offsets.resize(slots, 0.0);
            self.lifts.resize(slots, 0.0);
        }
        for offset in &mut self.offsets {
            *offset = 0.0;
        }
        for lift in &mut self.lifts {
            *lift = 0.0;
        }
    }

    /// 推进一帧：t 是从翻页开始算起的秒数，duration 是滚动时长。
    ///
    /// - `slots`：本帧要算的槽位数（屏幕会扫过的卡片数，见 `slots_for`）；
    /// - `visible`：一屏能摆几张卡，只用来封顶起手延迟。
    ///
    /// 返回 true 表示「还在动」，调用方保留动画循环；false 时已把状态清零。
    pub(super) fn advance(
        &mut self,
        t: f32,
        duration: f32,
        slots: usize,
        visible: usize,
        smooth: bool,
    ) -> bool {
        if !self.active {
            return false;
        }
        let duration = duration.max(0.001);
        // 不顺滑（直接翻页）时不要风，落地即静止。
        if !smooth {
            self.stop();
            return false;
        }
        let cards = slots.min(self.offsets.len()).max(1);
        // 起手延迟最多只涨到「一屏最后一张」：滚动中才进入画面的那几张与它同步起手，
        // 否则窗口越宽、翻页越多，动画尾巴会被拖得越长。
        let last_delay_slot = visible.max(1).saturating_sub(1);
        // 收尾阶段走完就该停：滚动时长 + 最后一张卡的延迟 + 收尾波。
        let total = duration + CARD_DELAY * last_delay_slot as f32 + TAIL;
        if t >= total {
            self.stop();
            return false;
        }

        if self.reduced {
            // D：只抬起 2px，一个平缓的半波；滚动一停就收工，不多跑帧。
            if t >= duration {
                self.stop();
                return false;
            }
            let p = (t / duration).clamp(0.0, 1.0);
            let lift = -(REDUCED_LIFT * (PI * p).sin());
            for slot in &mut self.lifts[..cards] {
                *slot = lift;
            }
            return true;
        }

        for index in 0..cards {
            // 每张卡自己的时间：越靠后越晚起手，风才是「扫」过去而不是整排一起抖。
            let ti = (t - CARD_DELAY * index.min(last_delay_slot) as f32).max(0.0);
            let pi = (ti / duration).clamp(0.0, 1.0);
            let phase = index as f32 * PHASE;
            // 包络用**全局时钟**：起手 30ms 拉到满幅，整段滚动保持满幅，滚动一停就衰减。
            // 若用每张卡自己的 ti 算包络，晚起手的卡片会在滚动停下之后才进入满幅，
            // 于是「风」全堆在停下之后（右半边卡以前就是这样）。
            let env = if t < SWAY_ATTACK {
                t / SWAY_ATTACK
            } else if t <= duration {
                1.0
            } else {
                (-SWAY_DECAY * (t - duration)).exp()
            };

            // ① 跟手滞后：整排往前冲，卡片落后一拍（单调项，负责「有重量」）。
            // 这是**整排一致**的位移，不占「相邻卡会不会叠住」的预算，所以单独加、不参与夹紧。
            let trail = -TRAIL_AMP * (1.0 - pi).powi(2);
            // ② 摆动：真正的往复——先被吹出去再荡回来，这是「看得出在晃」的主力。
            // 停下后的收尾也靠它（env 在滚动结束后衰减），不再另叠一份「收尾波」：
            // 另叠的那份在 after=0 时从 0 跳到满幅，滚动停下的那一帧会硬跳 4–7px。
            let mut relative = SWAY_AMP * env * (2.0 * PI * ti / SWAY_PERIOD - phase).sin();

            // ③ 偶发阵风：整体再推一把（开关打开才算）；同样乘 env，停下时不会突然消失。
            if self.gust > 0.0 {
                let g = (-(((pi - 0.70) / 0.22).powi(2))).exp();
                relative += GUST_AMP * self.gust * env * g * (index as f32 * 1.7).sin();
            }
            // 只夹相对位移（卡与卡的差）、不夹拖尾：把两者加完再夹的话，
            // 拖尾 −10px 会把摆动吃掉一半，被夹在 −15 的卡片会整整 0.1s 纹丝不动。
            let dx = trail + relative.clamp(-MAX_OFFSET, MAX_OFFSET);

            // ④ 上下飘：纸被风吹起来的那一下，竖直方向最抓眼睛（只能往上）。
            // 全程同一个式子：0.55+0.45·sin 的值域是 [0.1,1]，卡片永远在绳上方 0.6–6px，
            // 停下后交给 env 衰减；不用分支，也就不会有「停下那一帧突然落地」的跳。
            let bob = BOB_AMP * env * (0.55 + 0.45 * (2.0 * PI * ti / BOB_PERIOD - phase * 1.3).sin());

            if let Some(slot) = self.offsets.get_mut(index) {
                *slot = dx;
            }
            if let Some(slot) = self.lifts.get_mut(index) {
                *slot = -bob;
            }
        }
        true
    }

    /// 立刻归零并停掉（动画结束、切页、切筛选时都要走这里）。
    pub(super) fn stop(&mut self) {
        self.active = false;
        for offset in &mut self.offsets {
            *offset = 0.0;
        }
        for lift in &mut self.lifts {
            *lift = 0.0;
        }
    }
}

/// 一次平滑翻页会扫过两页卡片，槽位按「一屏张数 × 2 + 余量」给足。
///
/// 注意这是**按本页锚点**算的槽位数，不是全列表序号：以前按绝对序号取位移，
/// 第二页起序号超过容量，卡片恒为 0，风就只剩第一页有。
pub(super) fn slots_for(page_size: usize) -> usize {
    page_size.max(1) * 2 + 4
}

/// 全列表序号 → 本次翻页的风动槽位（渲染与单测共用同一口径）。
pub(super) fn slot_of(index: usize, anchor: usize) -> usize {
    index.saturating_sub(anchor)
}

/// 按页号算一个稳定的「风强度」，用来决定这一页有没有阵风。
///
/// 不用随机数：同一页来回翻表现一致，也不会因为每帧取随机而变成噪点。
fn page_strength(page: usize) -> f32 {
    // 乘一个大素数再取低位，做出肉眼看起来够散但完全确定的分布。
    let mixed = page.wrapping_mul(7919).wrapping_add(104_729) % 100;
    mixed as f32 / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 走完整段动画后必须静止且位移归零，否则「静态零重绘」会破功。
    #[test]
    fn settles_to_zero() {
        let ps = 4usize;
        let slots = slots_for(ps);
        let mut wind = Wind::new(8);
        wind.begin(0, slots, false, false);
        let duration = 0.22f32;
        let mut t = 0.0;
        while t < 2.0 {
            if !wind.advance(t, duration, slots, ps, true) {
                break;
            }
            t += 0.016;
        }
        assert_eq!(wind.dx(0), 0.0);
        assert_eq!(wind.dx(slot_of(5, 0)), 0.0);
        assert_eq!(wind.dy(0), 0.0);
    }

    /// 复现「只有第一页有风」：槽位改成本页锚点后，第 3 页的卡片必须拿到非零位移。
    #[test]
    fn later_pages_have_wind() {
        let ps = 4usize; // 920 逻辑宽下每页 4 张
        let slots = slots_for(ps);
        // 从空状态起（容量故意只给 1），靠 begin 扩容。
        let mut wind = Wind::new(1);
        // 第 3 页（page=2）屏幕上的首张卡绝对序号 = page*ps - 1（渲染 first 口径）。
        let anchor = 2 * ps - 1;
        wind.begin(2, slots, false, false);
        // 整段动画逐帧取样：只看某一帧会碰上摆动过零（那一瞬合法地接近 0）。
        let mut peak = vec![0.0f32; ps];
        let mut t = 0.0;
        while t < 1.2 {
            if !wind.advance(t, 0.22, slots, ps, true) {
                break;
            }
            for (i, slot) in (anchor..anchor + ps).map(|index| slot_of(index, anchor)).enumerate() {
                peak[i] = peak[i].max(wind.dx(slot).abs());
            }
            t += 0.016;
        }
        let moved = peak.iter().filter(|px| **px > 1.0).count();
        assert_eq!(moved, ps, "第 3 页应有 {ps} 张卡在动，实际 {moved} 张（峰值 {peak:?}）");
    }

    /// 一次翻页里渲染会取到的槽位都要在容量内，越界就等于那几张没风。
    #[test]
    fn render_slots_fit_capacity() {
        for ps in 1..=14usize {
            let slots = slots_for(ps);
            for page in 1..8usize {
                let anchor = (page * ps).saturating_sub(1);
                // 下滚时渲染范围会从锚点扫到锚点 + 2 屏；上滚时回到锚点。
                for index in anchor..=anchor + 2 * ps + 1 {
                    assert!(
                        slot_of(index, anchor) < slots,
                        "ps={ps} page={page} index={index} 超出槽位 {slots}"
                    );
                }
            }
        }
    }

    /// 每张可见卡都必须在**滚动过程中**就在动：右半边不能等到滚动停下才开始摆。
    /// （以前 CARD_DELAY 0.06 × 7 = 0.42s > 滚动 0.22s，第 5 张起滚动期 dx 恒为 −10、零摆动。）
    #[test]
    fn every_visible_card_moves_during_scroll() {
        let ps = 8usize;
        let slots = slots_for(ps);
        let mut wind = Wind::new(slots);
        wind.begin(0, slots, false, false);
        let duration = 0.22f32;
        let mut low = vec![f32::MAX; ps];
        let mut high = vec![f32::MIN; ps];
        let mut t = 0.0;
        while t < duration {
            wind.advance(t, duration, slots, ps, true);
            for slot in 0..ps {
                let dx = wind.dx(slot);
                low[slot] = low[slot].min(dx);
                high[slot] = high[slot].max(dx);
            }
            t += 0.016;
        }
        let still: Vec<String> = (0..ps)
            .filter(|slot| high[*slot] - low[*slot] < 4.0)
            .map(|slot| format!("slot{slot}={:.1}px", high[slot] - low[slot]))
            .collect();
        assert!(still.is_empty(), "滚动期没在动的卡：{}", still.join(", "));
    }

    /// 摆动的主能量必须在滚动期内，而不是停下之后（「效果太后置」的回归点）。
    #[test]
    fn sway_energy_is_inside_the_scroll() {
        let ps = 8usize;
        let slots = slots_for(ps);
        let mut wind = Wind::new(slots);
        wind.begin(0, slots, false, false);
        let duration = 0.22f32;
        // 拆出「摆动部分」：dx 减掉拖尾基线 −TRAIL_AMP×(1−pi)²。
        let mut inside_sum = 0.0f32;
        let mut inside_n = 0usize;
        let mut after_sum = 0.0f32;
        let mut after_n = 0usize;
        let mut t = 0.0;
        while t < duration + 0.4 {
            wind.advance(t, duration, slots, ps, true);
            for slot in 0..ps {
                let ti = (t - CARD_DELAY * slot.min(ps - 1) as f32).max(0.0);
                let baseline = -TRAIL_AMP * (1.0 - (ti / duration).clamp(0.0, 1.0)).powi(2);
                let sway = (wind.dx(slot) - baseline).abs();
                if t < duration {
                    inside_sum += sway;
                    inside_n += 1;
                } else {
                    after_sum += sway;
                    after_n += 1;
                }
            }
            t += 0.016;
        }
        let inside = inside_sum / inside_n.max(1) as f32;
        let after = after_sum / after_n.max(1) as f32;
        assert!(
            inside > after * 1.5,
            "滚动期平均摆动 {inside:.2}px 应该明显大于停下后 {after:.2}px"
        );
    }

    /// 翻页模式（不顺滑）不该有风动。
    #[test]
    fn no_wind_when_not_smooth() {
        let mut wind = Wind::new(8);
        wind.begin(1, 6, true, false);
        assert!(!wind.advance(0.1, 0.22, 6, 4, false));
        assert_eq!(wind.dx(2), 0.0);
    }

    /// 减少动效时只抬不横移。
    #[test]
    fn reduced_motion_only_lifts() {
        let mut wind = Wind::new(8);
        wind.begin(0, 6, true, true);
        wind.advance(0.11, 0.22, 6, 4, true);
        assert_eq!(wind.dx(3), 0.0);
        assert!(wind.dy(0) < 0.0);
    }

    /// 阵风开关关掉时不应有额外摆动。
    #[test]
    fn gust_off_has_no_gust() {
        let mut wind = Wind::new(8);
        wind.begin(3, 6, false, false);
        assert_eq!(wind.gust, 0.0);
        wind.begin(3, 6, true, false);
        // 同一页决定强度，是确定值。
        let first = wind.gust;
        wind.begin(3, 6, true, false);
        assert_eq!(first, wind.gust);
    }
}
