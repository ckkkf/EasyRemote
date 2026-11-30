//! 触摸手势 → 桌面输入（P8-T6 的纯逻辑部分）。
//!
//! 被控端（macOS / Windows）**没有**触摸注入：协议里的 [er_proto::input::InputEvent::Touch]
//! 到了本机只能变成鼠标和滚轮。所以主控端（Android）的手指动作要在这里翻译：
//!
//! | 手势 | 翻译成 |
//! |---|---|
//! | 单指点按（短、几乎不动） | 左键按下 + 抬起 |
//! | 单指长按（≥ 阈值且不动） | 右键按下 + 抬起 |
//! | 单指拖动 | 左键按下 + 一串移动 + 抬起 |
//! | 双指上下滑 | 滚轮（纵向） |
//! | 双指捏合 | Ctrl + 滚轮（宿主把 Ctrl+滚轮当缩放） |
//!
//! 这一层是**纯状态机**，不碰平台 API，所以可以在没有真机的环境里完整测。

use er_proto::input::{InputEvent, MouseButton, TouchPhase};
use std::time::Instant;

/// 手势判定的阈值。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GestureConfig {
    /// 点按的最长持续时间（毫秒）。
    pub tap_max_ms: u64,
    /// 点按允许的最大位移（归一化坐标，1.0 = 整屏宽）。
    pub tap_max_move: f32,
    /// 长按阈值（毫秒）。
    pub long_press_ms: u64,
    /// 双指位移换算成滚轮的灵敏度：归一化位移 / 该值 = 滚轮格数。
    pub scroll_sensitivity: f32,
}

impl Default for GestureConfig {
    fn default() -> Self {
        Self {
            tap_max_ms: 250,
            tap_max_move: 0.01,
            long_press_ms: 500,
            scroll_sensitivity: 0.05,
        }
    }
}

/// 当前处于哪种手势。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 没有手指按着。
    Idle,
    /// 一根手指按着，还没超过「点按」的位移阈值。
    Pressed,
    /// 已经进入拖动（左键按住中）。
    Dragging,
    /// 两根手指按着（滚轮/缩放）。
    TwoFinger,
}

struct Finger {
    id: u32,
    x: f32,
    y: f32,
    down_at: Instant,
    /// 按下时的位置，用来判断「有没有动」。
    origin_x: f32,
    origin_y: f32,
    /// 这根手指是从「双指手势」里剩下的——抬起时**不能**当成点击。
    ///
    /// 场景：双指滑动之后先抬一根、再抬另一根。剩下那根如果按普通点按处理，
    /// 就会在第二次抬起时冒出一个左键单击——用户明明只是滚动了一下。
    suppress_click: bool,
}

/// 把触摸序列翻译成桌面输入事件。
pub struct TouchGestureMapper {
    config: GestureConfig,
    mode: Mode,
    first: Option<Finger>,
    second: Option<Finger>,
    /// 上一次双指的中心 y（用来算位移增量）。
    last_two_y: f32,
    /// 上一次双指的距离（用来算捏合增量）。
    last_spread: f32,
}

impl TouchGestureMapper {
    pub fn new() -> Self {
        Self::with_config(GestureConfig::default())
    }

    pub fn with_config(config: GestureConfig) -> Self {
        Self {
            config,
            mode: Mode::Idle,
            first: None,
            second: None,
            last_two_y: 0.0,
            last_spread: 0.0,
        }
    }

    /// 当前是否还有手指按着（诊断用）。
    pub fn is_active(&self) -> bool {
        self.mode != Mode::Idle
    }

    /// 喂一个触摸事件，返回要发给被控端的事件（可能为空）。
    pub fn touch(&mut self, event: &InputEvent, now: Instant) -> Vec<InputEvent> {
        let InputEvent::Touch {
            id, phase, x, y, ..
        } = event
        else {
            return Vec::new();
        };
        match phase {
            TouchPhase::Down => self.on_down(*id, *x, *y, now),
            TouchPhase::Move => self.on_move(*id, *x, *y, now),
            TouchPhase::Up => self.on_up(*id, *x, *y, now),
            TouchPhase::Cancel => self.cancel(),
        }
    }

    fn on_down(&mut self, id: u32, x: f32, y: f32, now: Instant) -> Vec<InputEvent> {
        let finger = Finger {
            id,
            x,
            y,
            down_at: now,
            origin_x: x,
            origin_y: y,
            suppress_click: false,
        };
        if self.first.is_none() {
            self.first = Some(finger);
            self.mode = Mode::Pressed;
            return Vec::new();
        }
        // 第二根手指：如果正在拖动，先把左键松开，避免「拖到一半变成滚轮」卡住按键。
        let mut out = Vec::new();
        if self.mode == Mode::Dragging {
            out.push(InputEvent::PointerButton {
                button: MouseButton::Left,
                pressed: false,
            });
        }
        self.second = Some(finger);
        self.mode = Mode::TwoFinger;
        let (center_y, spread) = self.two_finger_metrics();
        self.last_two_y = center_y;
        self.last_spread = spread;
        out
    }

    fn on_move(&mut self, id: u32, x: f32, y: f32, now: Instant) -> Vec<InputEvent> {
        match self.mode {
            Mode::Idle => Vec::new(),
            Mode::Pressed => self.move_single(id, x, y, now),
            Mode::Dragging => self.move_single(id, x, y, now),
            Mode::TwoFinger => self.move_two(id, x, y),
        }
    }

    fn move_single(&mut self, id: u32, x: f32, y: f32, now: Instant) -> Vec<InputEvent> {
        let Some(finger) = self.first.as_mut() else {
            return Vec::new();
        };
        if finger.id != id {
            return Vec::new();
        }
        finger.x = x;
        finger.y = y;
        let moved = (x - finger.origin_x).abs().max((y - finger.origin_y).abs());
        let mut out = Vec::new();
        if self.mode == Mode::Pressed && moved > self.config.tap_max_move {
            // 超过点按阈值 → 进入拖动，先按下左键。
            self.mode = Mode::Dragging;
            out.push(InputEvent::PointerButton {
                button: MouseButton::Left,
                pressed: true,
            });
        }
        if self.mode == Mode::Dragging {
            out.push(pointer_move(x, y));
        }
        let _ = now;
        out
    }

    fn move_two(&mut self, id: u32, x: f32, y: f32) -> Vec<InputEvent> {
        if let Some(finger) = self.first.as_mut() {
            if finger.id == id {
                finger.x = x;
                finger.y = y;
            }
        }
        if let Some(finger) = self.second.as_mut() {
            if finger.id == id {
                finger.x = x;
                finger.y = y;
            }
        }
        let (center_y, spread) = self.two_finger_metrics();
        let dy = center_y - self.last_two_y;
        let dspread = spread - self.last_spread;
        self.last_two_y = center_y;
        self.last_spread = spread;

        // 捏合优先：距离变化明显时按缩放处理（Ctrl + 滚轮）。
        if dspread.abs() > dy.abs() {
            let steps = (dspread / self.config.scroll_sensitivity).round() as i32;
            if steps == 0 {
                return Vec::new();
            }
            return vec![
                key_ctrl(true),
                InputEvent::Wheel {
                    delta_x: 0,
                    delta_y: steps,
                },
                key_ctrl(false),
            ];
        }
        let steps = (dy / self.config.scroll_sensitivity).round() as i32;
        if steps == 0 {
            return Vec::new();
        }
        vec![InputEvent::Wheel {
            delta_x: 0,
            delta_y: -steps,
        }]
    }

    fn on_up(&mut self, id: u32, x: f32, y: f32, now: Instant) -> Vec<InputEvent> {
        let mut out = Vec::new();
        match self.mode {
            Mode::TwoFinger => {
                // 抬起的是哪根手指都行：剩下的那根回到「单指按下」状态。
                if self.first.as_ref().is_some_and(|f| f.id == id) {
                    self.first = self.second.take();
                } else if self.second.as_ref().is_some_and(|f| f.id == id) {
                    self.second = None;
                }
                if self.first.is_none() {
                    self.mode = Mode::Idle;
                } else {
                    self.mode = Mode::Pressed;
                    if let Some(finger) = self.first.as_mut() {
                        finger.origin_x = finger.x;
                        finger.origin_y = finger.y;
                        finger.down_at = now;
                        // 从双指手势退下来的手指：抬起不算点击。
                        finger.suppress_click = true;
                    }
                }
                out
            }
            Mode::Pressed | Mode::Dragging => {
                let Some(finger) = self.first.take() else {
                    self.mode = Mode::Idle;
                    return Vec::new();
                };
                if finger.id != id {
                    self.first = Some(finger);
                    return Vec::new();
                }
                if self.mode == Mode::Dragging {
                    out.push(pointer_move(x, y));
                    out.push(InputEvent::PointerButton {
                        button: MouseButton::Left,
                        pressed: false,
                    });
                } else {
                    let held = now.saturating_duration_since(finger.down_at);
                    let moved = (x - finger.origin_x).abs().max((y - finger.origin_y).abs());
                    if finger.suppress_click {
                        // 双指手势剩下的那根手指：只允许拖动，不允许变成点击。
                        self.mode = Mode::Idle;
                        return out;
                    }
                    if moved <= self.config.tap_max_move
                        && held.as_millis() as u64 >= self.config.long_press_ms
                    {
                        // 长按不动 → 右键单击（等同于「上下文菜单」）。
                        out.push(pointer_move(x, y));
                        out.push(InputEvent::PointerButton {
                            button: MouseButton::Right,
                            pressed: true,
                        });
                        out.push(InputEvent::PointerButton {
                            button: MouseButton::Right,
                            pressed: false,
                        });
                    } else if held.as_millis() as u64 <= self.config.tap_max_ms {
                        // 短按 → 左键单击。
                        out.push(pointer_move(x, y));
                        out.push(InputEvent::PointerButton {
                            button: MouseButton::Left,
                            pressed: true,
                        });
                        out.push(InputEvent::PointerButton {
                            button: MouseButton::Left,
                            pressed: false,
                        });
                    }
                    // 其余情况（按了很久又动了但没超过拖动阈值）什么都不发：
                    // 宁可丢一次点击，也不要发一个用户没意图的按键。
                }
                self.mode = Mode::Idle;
                out
            }
            Mode::Idle => Vec::new(),
        }
    }

    /// 系统取消（来电、手势被系统抢走）：把可能按住的键松开。
    pub fn cancel(&mut self) -> Vec<InputEvent> {
        let mut out = Vec::new();
        if self.mode == Mode::Dragging {
            out.push(InputEvent::PointerButton {
                button: MouseButton::Left,
                pressed: false,
            });
        }
        self.mode = Mode::Idle;
        self.first = None;
        self.second = None;
        out
    }

    fn two_finger_metrics(&self) -> (f32, f32) {
        let (Some(a), Some(b)) = (self.first.as_ref(), self.second.as_ref()) else {
            return (0.0, 0.0);
        };
        let center_y = (a.y + b.y) / 2.0;
        let dx = a.x - b.x;
        let dy = a.y - b.y;
        (center_y, (dx * dx + dy * dy).sqrt())
    }
}

impl Default for TouchGestureMapper {
    fn default() -> Self {
        Self::new()
    }
}

fn pointer_move(x: f32, y: f32) -> InputEvent {
    InputEvent::PointerMove {
        x,
        y,
        absolute: true,
        display: 0,
    }
}

fn key_ctrl(pressed: bool) -> InputEvent {
    InputEvent::Key {
        code: er_proto::input::KeyCode::new(0xe0),
        pressed,
        modifiers: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn touch(id: u32, phase: TouchPhase, x: f32, y: f32) -> InputEvent {
        InputEvent::Touch {
            id,
            phase,
            x,
            y,
            pressure: 1.0,
        }
    }

    fn buttons(events: &[InputEvent]) -> Vec<(MouseButton, bool)> {
        events
            .iter()
            .filter_map(|event| match event {
                InputEvent::PointerButton { button, pressed } => Some((*button, *pressed)),
                _ => None,
            })
            .collect()
    }

    fn wheels(events: &[InputEvent]) -> Vec<i32> {
        events
            .iter()
            .filter_map(|event| match event {
                InputEvent::Wheel { delta_y, .. } => Some(*delta_y),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_short_tap_becomes_a_left_click() {
        let mut mapper = TouchGestureMapper::new();
        let t0 = Instant::now();
        assert!(mapper
            .touch(&touch(1, TouchPhase::Down, 0.5, 0.5), t0)
            .is_empty());
        let events = mapper.touch(
            &touch(1, TouchPhase::Up, 0.5, 0.5),
            t0 + Duration::from_millis(80),
        );
        assert_eq!(
            buttons(&events),
            vec![(MouseButton::Left, true), (MouseButton::Left, false)]
        );
        assert!(!mapper.is_active());
    }

    #[test]
    fn a_long_press_without_movement_becomes_a_right_click() {
        let mut mapper = TouchGestureMapper::new();
        let t0 = Instant::now();
        mapper.touch(&touch(1, TouchPhase::Down, 0.3, 0.3), t0);
        let events = mapper.touch(
            &touch(1, TouchPhase::Up, 0.3, 0.3),
            t0 + Duration::from_millis(700),
        );
        assert_eq!(
            buttons(&events),
            vec![(MouseButton::Right, true), (MouseButton::Right, false)]
        );
    }

    #[test]
    fn dragging_holds_the_left_button_for_the_whole_gesture() {
        let mut mapper = TouchGestureMapper::new();
        let t0 = Instant::now();
        mapper.touch(&touch(1, TouchPhase::Down, 0.2, 0.2), t0);
        // 超过点按阈值 → 左键按下 + 一次移动。
        let events = mapper.touch(
            &touch(1, TouchPhase::Move, 0.4, 0.2),
            t0 + Duration::from_millis(30),
        );
        assert_eq!(buttons(&events), vec![(MouseButton::Left, true)]);
        assert!(matches!(
            events.last(),
            Some(InputEvent::PointerMove { .. })
        ));
        // 继续移动只发移动，不重复按下。
        let more = mapper.touch(
            &touch(1, TouchPhase::Move, 0.6, 0.2),
            t0 + Duration::from_millis(60),
        );
        assert!(buttons(&more).is_empty());
        // 抬起时发最后一帧 + 松开。
        let up = mapper.touch(
            &touch(1, TouchPhase::Up, 0.6, 0.2),
            t0 + Duration::from_millis(90),
        );
        assert_eq!(buttons(&up), vec![(MouseButton::Left, false)]);
    }

    #[test]
    fn two_fingers_scroll_instead_of_clicking() {
        let mut mapper = TouchGestureMapper::new();
        let t0 = Instant::now();
        mapper.touch(&touch(1, TouchPhase::Down, 0.5, 0.5), t0);
        mapper.touch(&touch(2, TouchPhase::Down, 0.5, 0.6), t0);
        // 两指整体上移 → 向下滚动（内容往上走）。
        let events = mapper.touch(
            &touch(1, TouchPhase::Move, 0.5, 0.4),
            t0 + Duration::from_millis(20),
        );
        let more = mapper.touch(
            &touch(2, TouchPhase::Move, 0.5, 0.5),
            t0 + Duration::from_millis(20),
        );
        assert!(
            !wheels(&events).is_empty() || !wheels(&more).is_empty(),
            "two-finger drag must produce wheel events"
        );
        // 抬起两根手指：不该出现任何点击。
        let up1 = mapper.touch(
            &touch(1, TouchPhase::Up, 0.5, 0.4),
            t0 + Duration::from_millis(40),
        );
        let up2 = mapper.touch(
            &touch(2, TouchPhase::Up, 0.5, 0.5),
            t0 + Duration::from_millis(40),
        );
        assert!(buttons(&up1).is_empty());
        assert!(buttons(&up2).is_empty());
        assert!(!mapper.is_active());
    }

    #[test]
    fn a_second_finger_releases_a_drag_that_was_in_progress() {
        let mut mapper = TouchGestureMapper::new();
        let t0 = Instant::now();
        mapper.touch(&touch(1, TouchPhase::Down, 0.2, 0.2), t0);
        mapper.touch(
            &touch(1, TouchPhase::Move, 0.5, 0.2),
            t0 + Duration::from_millis(20),
        );
        // 第二根手指落下：必须先把左键松开，否则按键会卡在按下状态。
        let events = mapper.touch(
            &touch(2, TouchPhase::Down, 0.8, 0.8),
            t0 + Duration::from_millis(30),
        );
        assert_eq!(buttons(&events), vec![(MouseButton::Left, false)]);
    }

    #[test]
    fn cancelling_releases_a_held_button() {
        let mut mapper = TouchGestureMapper::new();
        let t0 = Instant::now();
        mapper.touch(&touch(1, TouchPhase::Down, 0.2, 0.2), t0);
        mapper.touch(
            &touch(1, TouchPhase::Move, 0.5, 0.2),
            t0 + Duration::from_millis(20),
        );
        let events = mapper.touch(
            &touch(1, TouchPhase::Cancel, 0.5, 0.2),
            t0 + Duration::from_millis(30),
        );
        assert_eq!(buttons(&events), vec![(MouseButton::Left, false)]);
        assert!(!mapper.is_active());
    }

    #[test]
    fn a_move_for_an_unknown_finger_is_ignored() {
        let mut mapper = TouchGestureMapper::new();
        let t0 = Instant::now();
        assert!(mapper
            .touch(&touch(9, TouchPhase::Move, 0.1, 0.1), t0)
            .is_empty());
        assert!(!mapper.is_active());
    }
}
