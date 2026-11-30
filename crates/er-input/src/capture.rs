//! 输入采集（P8-T6）：把平台事件压成协议事件，**平台无关、可测**。
//!
//! 这里解决三个真问题：
//!
//! 1. **指针移动太密**：高刷鼠标一秒能报 1000 次，直接透传会打爆链路。
//!    这里按「一帧最多一次」合并，累计位移不丢（只丢中间采样点）。
//! 2. **修饰键会卡住**：窗口失焦时系统不一定补发 key-up，主机就会一直按着 Shift。
//!    这里维护修饰键状态，失焦时统一补发。
//! 3. **绝对坐标越界**：拖到窗口外会报 <0 或 >1，主机侧会点到奇怪的地方。
//!    这里做钳制，不交给主机兜底。

use er_proto::input::{modifiers, InputEvent, KeyCode, MouseButton};
use std::time::{Duration, Instant};

/// 一帧的时间预算：默认 8ms（约 120fps）。合并窗口取它，保证「一帧最多一次移动」。
pub const DEFAULT_FRAME_BUDGET: Duration = Duration::from_millis(8);

/// 指针采集器。
#[derive(Debug)]
pub struct PointerCapture {
    frame_budget: Duration,
    /// 绝对模式下累积的待发位置（只保留最新）。
    pending_absolute: Option<(f32, f32, u8)>,
    /// 相对模式下累积的位移（必须累加，不能只留最新）。
    pending_delta: (f32, f32),
    last_flush: Instant,
    display: u8,
}

impl PointerCapture {
    pub fn new() -> Self {
        Self::with_budget(DEFAULT_FRAME_BUDGET)
    }

    pub fn with_budget(frame_budget: Duration) -> Self {
        Self {
            frame_budget,
            pending_absolute: None,
            pending_delta: (0.0, 0.0),
            last_flush: Instant::now(),
            display: 0,
        }
    }

    /// 记录一次绝对坐标移动（0.0-1.0）。越界会被钳制。
    pub fn absolute(&mut self, x: f32, y: f32, display: u8) {
        self.display = display;
        self.pending_absolute = Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), display));
    }

    /// 记录一次相对位移（原始计数）。
    pub fn relative(&mut self, dx: f32, dy: f32) {
        self.pending_delta.0 += dx;
        self.pending_delta.1 += dy;
    }

    /// 到点就吐事件；没到点返回空。
    pub fn flush(&mut self, now: Instant) -> Option<InputEvent> {
        if now.duration_since(self.last_flush) < self.frame_budget {
            return None;
        }
        self.last_flush = now;
        if let Some((x, y, display)) = self.pending_absolute.take() {
            self.pending_delta = (0.0, 0.0);
            return Some(InputEvent::PointerMove {
                x,
                y,
                absolute: true,
                display,
            });
        }
        let (dx, dy) = self.pending_delta;
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        self.pending_delta = (0.0, 0.0);
        Some(InputEvent::PointerMove {
            x: dx,
            y: dy,
            absolute: false,
            display: self.display,
        })
    }

    /// 丢掉未发出的移动（切窗口时用，避免把旧位置补发出去）。
    pub fn discard(&mut self) {
        self.pending_absolute = None;
        self.pending_delta = (0.0, 0.0);
    }
}

impl Default for PointerCapture {
    fn default() -> Self {
        Self::new()
    }
}

/// 键盘采集器：维护修饰键状态，失焦时统一补发 key-up。
#[derive(Debug, Default)]
pub struct KeyboardCapture {
    /// 已按下且还没抬起的键（HID usage）。
    pressed: Vec<KeyCode>,
}

impl KeyboardCapture {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前修饰键掩码。
    pub fn modifiers(&self) -> u8 {
        let mut mask = 0u8;
        for key in &self.pressed {
            if let Some(bit) = key.modifier_bit() {
                mask |= 1 << bit;
            }
        }
        mask
    }

    /// 按下/抬起一个键。重复按下同一个键会被忽略（系统会补发 repeat，这里只认状态）。
    pub fn key(&mut self, code: KeyCode, pressed: bool) -> Option<InputEvent> {
        let already = self.pressed.contains(&code);
        if pressed && already {
            return None;
        }
        if pressed {
            self.pressed.push(code);
        } else {
            self.pressed.retain(|held| *held != code);
        }
        Some(InputEvent::Key {
            code,
            pressed,
            modifiers: self.modifiers(),
        })
    }

    /// 失焦：把所有按下的键补发 key-up。返回按顺序的事件。
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        let keys: Vec<KeyCode> = self.pressed.drain(..).collect();
        keys.into_iter()
            .map(|code| InputEvent::Key {
                code,
                pressed: false,
                modifiers: 0,
            })
            .collect()
    }

    /// 当前按下的键数（诊断用）。
    pub fn held(&self) -> usize {
        self.pressed.len()
    }
}

/// 鼠标按键事件（无状态，直接转发）。
pub fn button(button: MouseButton, pressed: bool) -> InputEvent {
    InputEvent::PointerButton { button, pressed }
}

/// 滚轮事件（正负号表示方向，量纲由主机解释）。
pub fn wheel(delta_x: i32, delta_y: i32) -> InputEvent {
    InputEvent::Wheel { delta_x, delta_y }
}

/// 组合键判定：`Ctrl+Shift+Q` 这类快捷键的修饰位是否齐全。
pub fn has_modifiers(mask: u8, required: u8) -> bool {
    mask & required == required
}

/// 常见修饰位组合（避免调用点写魔法数）。
pub mod chords {
    pub const CTRL: u8 = super::modifiers::LEFT_CTRL;
    pub const SHIFT: u8 = super::modifiers::LEFT_SHIFT;
    pub const ALT: u8 = super::modifiers::LEFT_ALT;
    pub const META: u8 = super::modifiers::LEFT_META;
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL_LEFT: KeyCode = KeyCode::new(0xe0);
    const KEY_A: KeyCode = KeyCode::new(0x04);

    #[test]
    fn relative_moves_are_coalesced_within_a_frame() {
        let mut capture = PointerCapture::with_budget(Duration::from_millis(8));
        let start = Instant::now();
        capture.last_flush = start;
        capture.relative(1.0, 2.0);
        capture.relative(3.0, 4.0);
        capture.relative(-1.0, 0.0);
        // 帧内：不发。
        assert!(capture.flush(start + Duration::from_millis(1)).is_none());
        // 到点：一次发出累计位移。
        match capture.flush(start + Duration::from_millis(9)) {
            Some(InputEvent::PointerMove { x, y, absolute, .. }) => {
                assert_eq!((x, y), (3.0, 6.0), "deltas must accumulate, not be dropped");
                assert!(!absolute);
            }
            other => panic!("expected a coalesced move, got {other:?}"),
        }
    }

    #[test]
    fn absolute_moves_keep_only_the_latest_and_clamp() {
        let mut capture = PointerCapture::with_budget(Duration::from_millis(8));
        let start = Instant::now();
        capture.last_flush = start;
        capture.absolute(0.2, 0.3, 1);
        capture.absolute(1.7, -0.4, 1);
        match capture.flush(start + Duration::from_millis(10)) {
            Some(InputEvent::PointerMove {
                x,
                y,
                absolute,
                display,
            }) => {
                assert_eq!((x, y), (1.0, 0.0), "out of range must be clamped");
                assert!(absolute);
                assert_eq!(display, 1);
            }
            other => panic!("expected an absolute move, got {other:?}"),
        }
    }

    #[test]
    fn modifier_state_follows_key_events() {
        let mut keyboard = KeyboardCapture::new();
        let down = keyboard.key(CTRL_LEFT, true).expect("key down");
        match down {
            InputEvent::Key {
                modifiers: mask, ..
            } => {
                assert_eq!(mask & modifiers::LEFT_CTRL, modifiers::LEFT_CTRL);
            }
            other => panic!("expected a key event, got {other:?}"),
        }
        // 重复按下不重复发（系统的 key repeat 不该被当成新按键）。
        assert!(keyboard.key(CTRL_LEFT, true).is_none());
        assert_eq!(keyboard.held(), 1);
        keyboard.key(CTRL_LEFT, false).expect("key up");
        assert_eq!(keyboard.modifiers(), 0);
    }

    #[test]
    fn losing_focus_releases_every_held_key() {
        let mut keyboard = KeyboardCapture::new();
        keyboard.key(CTRL_LEFT, true);
        keyboard.key(KEY_A, true);
        let released = keyboard.release_all();
        assert_eq!(released.len(), 2, "every held key needs a key-up");
        assert_eq!(keyboard.held(), 0);
        // 补发之后修饰位必须清零，否则主机会一直按着 Ctrl。
        for event in released {
            if let InputEvent::Key {
                pressed, modifiers, ..
            } = event
            {
                assert!(!pressed);
                assert_eq!(modifiers, 0);
            }
        }
    }

    #[test]
    fn chords_require_every_modifier() {
        let mask = modifiers::LEFT_CTRL | modifiers::LEFT_SHIFT;
        assert!(has_modifiers(mask, chords::CTRL | chords::SHIFT));
        assert!(!has_modifiers(mask, chords::CTRL | chords::ALT));
    }
}
