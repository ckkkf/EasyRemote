//! 图形验证码：七段数码管风格自绘 PNG + Redis 一次性校验。
//!
//! 设计要点：
//! * **不引第三方打码服务**（需求：Rust 侧自绘）；
//! * 5 位数字，七段管渲染 + 噪点 + 干扰线，人可读、OCR 有成本；
//! * 答案只以 `HMAC-SHA256(ticket_secret, "captcha|id|code")` 存 Redis，TTL 120s，
//!   校验时 `GETDEL` 保证一次性（R4.4 枚举/重放）；
//! * 校验失败与过期返回同一个错误码，不泄露「是否存在」。

use crate::redis_keys;
use crate::state::AppState;
use crate::util::{constant_time_eq, hmac_sha256, random_token};
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::api::CaptchaDto;
use rand::Rng;

/// 画布尺寸（宽 × 高）。
const WIDTH: u32 = 150;
const HEIGHT: u32 = 50;
/// 每位数字的盒子与间距。
const DIGIT_W: i32 = 18;
const DIGIT_H: i32 = 28;
const DIGIT_GAP: i32 = 8;
const THICKNESS: i32 = 3;
/// 验证码位数。
const CODE_LEN: usize = 5;

/// 生成一个验证码并把答案写进 Redis，返回可下发的 DTO 与明文答案（后者只给单测用）。
pub(crate) async fn issue_with_code(state: &AppState) -> Result<(CaptchaDto, String)> {
    let code = random_code();
    let id = random_token("cap", 16);
    let digest = hex::encode(hmac_sha256(
        state.config.ticket_secret.as_bytes(),
        format!("captcha|{id}|{code}").as_bytes(),
    ));
    state
        .redis
        .set_ex(&redis_keys::captcha(&id), &digest, redis_keys::TTL_CAPTCHA)
        .await?;
    let png = render(&code)?;
    use base64::Engine;
    let dto = CaptchaDto {
        captcha_id: id,
        png_base64: base64::engine::general_purpose::STANDARD.encode(png),
        expires_in: redis_keys::TTL_CAPTCHA.as_secs(),
    };
    Ok((dto, code))
}

/// 下发验证码（对外只给 DTO）。
pub async fn issue(state: &AppState) -> Result<CaptchaDto> {
    Ok(issue_with_code(state).await?.0)
}

/// 校验并消费验证码。错误与过期返回同一个码。
pub async fn verify(state: &AppState, captcha_id: &str, code: &str) -> Result<()> {
    let key = redis_keys::captcha(captcha_id);
    let stored = state.redis.take(&key).await?.ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::AuthCaptchaInvalid,
            "captcha is invalid or expired",
        )
    })?;
    let expected = hex::encode(hmac_sha256(
        state.config.ticket_secret.as_bytes(),
        format!("captcha|{captcha_id}|{code}").as_bytes(),
    ));
    if !constant_time_eq(expected.as_bytes(), stored.as_bytes()) {
        return Err(EasyRemoteError::new(
            ErrorCode::AuthCaptchaInvalid,
            "captcha is invalid or expired",
        ));
    }
    Ok(())
}

fn random_code() -> String {
    let mut rng = rand::thread_rng();
    (0..CODE_LEN)
        .map(|_| char::from(b'0' + rng.gen_range(0..10u8)))
        .collect()
}

/// 把验证码渲染成 PNG（RGBA）。
pub fn render(code: &str) -> Result<Vec<u8>, EasyRemoteError> {
    let mut canvas = Canvas::new(WIDTH as i32, HEIGHT as i32);
    let mut rng = rand::thread_rng();
    // 噪点：让纯色背景的自动分割失效。
    for _ in 0..260 {
        let x = rng.gen_range(0..WIDTH as i32);
        let y = rng.gen_range(0..HEIGHT as i32);
        let shade = rng.gen_range(120..200u8);
        canvas.dot(x, y, [shade, shade, shade, 255]);
    }
    // 干扰线：两条斜线，颜色浅，不压住数字主体。
    for _ in 0..2 {
        let x0 = rng.gen_range(0..40);
        let y0 = rng.gen_range(0..HEIGHT as i32);
        let x1 = rng.gen_range(100..WIDTH as i32);
        let y1 = rng.gen_range(0..HEIGHT as i32);
        canvas.line(x0, y0, x1, y1, [170, 170, 190, 255]);
    }

    let total = DIGIT_W + DIGIT_GAP;
    let start_x = (WIDTH as i32 - (total * code.chars().count() as i32 - DIGIT_GAP)) / 2;
    for (index, ch) in code.chars().enumerate() {
        let Some(digit) = ch.to_digit(10) else {
            continue;
        };
        let x = start_x + index as i32 * total;
        let y = (HEIGHT as i32 - DIGIT_H) / 2 + rng.gen_range(-3..=3);
        let ink = [
            rng.gen_range(10..90u8),
            rng.gen_range(10..90u8),
            rng.gen_range(60..140u8),
            255,
        ];
        draw_digit(&mut canvas, x, y, digit as u8, ink);
    }

    encode_png(&canvas)
}

/// 七段管：a 顶、b 右上、c 右下、d 底、e 左下、f 左上、g 中。
fn segments_for(digit: u8) -> [bool; 7] {
    match digit {
        0 => [true, true, true, true, true, true, false],
        1 => [false, true, true, false, false, false, false],
        2 => [true, true, false, true, true, false, true],
        3 => [true, true, true, true, false, false, true],
        4 => [false, true, true, false, false, true, true],
        5 => [true, false, true, true, false, true, true],
        6 => [true, false, true, true, true, true, true],
        7 => [true, true, true, false, false, false, false],
        8 => [true, true, true, true, true, true, true],
        9 => [true, true, true, true, false, true, true],
        _ => [false; 7],
    }
}

fn draw_digit(canvas: &mut Canvas, x: i32, y: i32, digit: u8, ink: [u8; 4]) {
    let [a, b, c, d, e, f, g] = segments_for(digit);
    let w = DIGIT_W;
    let h = DIGIT_H;
    let t = THICKNESS;
    if a {
        canvas.rect(x, y, w, t, ink);
    }
    if b {
        canvas.rect(x + w - t, y, t, h / 2, ink);
    }
    if c {
        canvas.rect(x + w - t, y + h / 2, t, h / 2, ink);
    }
    if d {
        canvas.rect(x, y + h - t, w, t, ink);
    }
    if e {
        canvas.rect(x, y + h / 2, t, h / 2, ink);
    }
    if f {
        canvas.rect(x, y, t, h / 2, ink);
    }
    if g {
        canvas.rect(x, y + h / 2 - t / 2, w, t, ink);
    }
}

struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Self {
        // 浅色背景，避免深色主题下反色后不可读。
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&[244, 246, 250, 255]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn dot(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let offset = ((y * self.width + x) * 4) as usize;
        self.pixels[offset..offset + 4].copy_from_slice(&color);
    }

    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
        for dy in 0..h {
            for dx in 0..w {
                self.dot(x + dx, y + dy, color);
            }
        }
    }

    /// Bresenham：不需要抗锯齿，验证码要的就是硬边。
    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
        let (mut x, mut y) = (x0, y0);
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.dot(x, y, color);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }
}

fn encode_png(canvas: &Canvas) -> Result<Vec<u8>, EasyRemoteError> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, canvas.width as u32, canvas.height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // 请求路径上不允许 panic：编码失败就返回错误，让接口给出明确失败。
        let mut writer = encoder.write_header().map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "cannot encode the captcha")
                .with_detail(err.to_string())
        })?;
        writer.write_image_data(&canvas.pixels).map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "cannot encode the captcha")
                .with_detail(err.to_string())
        })?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_five_digits() {
        for _ in 0..200 {
            let code = random_code();
            assert_eq!(code.len(), CODE_LEN);
            assert!(code.chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn png_has_the_png_signature_and_expected_size() {
        let png = render("12345").expect("render");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // 画布尺寸在 IHDR 里（大端 4 字节）。
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((width, height), (WIDTH, HEIGHT));
    }

    #[test]
    fn digits_have_distinct_segments() {
        assert_ne!(segments_for(1), segments_for(8));
        assert_eq!(segments_for(8), [true; 7]);
        assert!(!segments_for(0)[6], "zero has no middle segment");
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::config::ServerConfig;

    fn test_config() -> ServerConfig {
        ServerConfig {
            jwt_secret: "captcha-unit-jwt-secret-0123456789".into(),
            ticket_secret: "captcha-unit-ticket-secret-0123456789".into(),
            // 单测并行跑，别让它们抢同一个中继端口；Redis 指向测试实例。
            relay_enabled: false,
            redis_url: std::env::var("ER_TEST_REDIS_URL")
                .unwrap_or_else(|_| "redis://127.0.0.1:56379".to_string()),
            ..ServerConfig::default()
        }
    }

    #[tokio::test]
    async fn issue_and_verify_round_trip() {
        let db = crate::db::Db::for_test().await.expect("db");
        let state = crate::AppState::with_db(test_config(), db)
            .await
            .expect("state");
        let (dto, code) = issue_with_code(&state).await.expect("issue");
        assert!(dto.png_base64.starts_with("iVBOR"), "PNG base64 prefix");
        assert_eq!(dto.expires_in, 120);

        // 正确答案通过，且一次性（第二次失败）。
        verify(&state, &dto.captcha_id, &code)
            .await
            .expect("first verify");
        assert!(
            verify(&state, &dto.captcha_id, &code).await.is_err(),
            "captcha must be single use"
        );
    }

    /// 未知 id 与错误答案必须**完全同一个**错误码与文案——
    /// 否则可以用错误码差异探测「这个 captcha_id 存不存在」（R4.4 防枚举）。
    #[tokio::test]
    async fn an_unknown_id_is_indistinguishable_from_a_wrong_code() {
        let db = crate::db::Db::for_test().await.expect("db");
        let state = crate::AppState::with_db(test_config(), db)
            .await
            .expect("state");
        let unknown = verify(&state, "cap_does_not_exist", "12345")
            .await
            .expect_err("unknown id");
        let (dto, code) = issue_with_code(&state).await.expect("issue");
        let wrong = if code.starts_with('1') {
            "20000"
        } else {
            "10000"
        };
        let mismatched = verify(&state, &dto.captcha_id, wrong)
            .await
            .expect_err("wrong code");
        assert_eq!(unknown.code, mismatched.code);
        assert_eq!(unknown.message, mismatched.message);
    }

    /// 摘要里绑定了 captcha_id：A 的答案不能解 B。
    #[tokio::test]
    async fn a_code_from_another_captcha_is_rejected() {
        let db = crate::db::Db::for_test().await.expect("db");
        let state = crate::AppState::with_db(test_config(), db)
            .await
            .expect("state");
        let (first, first_code) = issue_with_code(&state).await.expect("issue first");
        let (second, _second_code) = issue_with_code(&state).await.expect("issue second");
        assert_ne!(first.captcha_id, second.captcha_id);
        let err = verify(&state, &second.captcha_id, &first_code)
            .await
            .expect_err("a code must not unlock another captcha");
        assert_eq!(err.code, ErrorCode::AuthCaptchaInvalid);
    }

    /// 空答案直接拒绝，不能因为「空串的 hmac」走运通过。
    #[tokio::test]
    async fn an_empty_code_is_rejected() {
        let db = crate::db::Db::for_test().await.expect("db");
        let state = crate::AppState::with_db(test_config(), db)
            .await
            .expect("state");
        let (dto, _code) = issue_with_code(&state).await.expect("issue");
        let err = verify(&state, &dto.captcha_id, "")
            .await
            .expect_err("empty code");
        assert_eq!(err.code, ErrorCode::AuthCaptchaInvalid);
    }

    #[tokio::test]
    async fn wrong_code_is_rejected() {
        let db = crate::db::Db::for_test().await.expect("db");
        let state = crate::AppState::with_db(test_config(), db)
            .await
            .expect("state");
        let (dto, code) = issue_with_code(&state).await.expect("issue");
        let wrong = if code.starts_with('1') {
            "20000"
        } else {
            "10000"
        };
        let err = verify(&state, &dto.captcha_id, wrong)
            .await
            .expect_err("wrong code");
        assert_eq!(err.code, ErrorCode::AuthCaptchaInvalid);
        // 错一次就把票消费掉了，防暴力重试。
        assert!(verify(&state, &dto.captcha_id, &code).await.is_err());
    }
}
