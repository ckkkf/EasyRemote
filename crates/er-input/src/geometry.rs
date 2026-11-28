//! Display geometry and controller/host coordinate conversion.
//!
//! The controller sends pointer positions normalised to the selected display
//! (0.0-1.0). The host must convert them to global desktop coordinates in
//! points, which is what CoreGraphics, SendInput and evdev expect. Displays
//! can sit to the left of or above the primary one, so global coordinates may
//! be negative. Retina-class panels report point sizes half their pixel size,
//! which [DisplayGeometry::scale_factor] records.

use er_core::error::{EasyRemoteError, ErrorCode, Result};

/// One display in the host's desktop coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayGeometry {
    /// Ordinal advertised to controllers (0 = primary).
    pub index: u8,
    /// Platform display id (CGDirectDisplayID, adapter index, ...).
    pub id: u32,
    /// Left edge in global points; negative when left of the primary display.
    pub origin_x: f64,
    /// Top edge in global points; negative when above the primary display.
    pub origin_y: f64,
    pub width_pt: f64,
    pub height_pt: f64,
    /// Pixels per point (2.0 on Retina panels).
    pub scale_factor: f64,
}

impl DisplayGeometry {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        index: u8,
        id: u32,
        origin_x: f64,
        origin_y: f64,
        width_pt: f64,
        height_pt: f64,
        scale_factor: f64,
    ) -> Self {
        Self {
            index,
            id,
            origin_x,
            origin_y,
            width_pt,
            height_pt,
            scale_factor,
        }
    }

    /// Whether the display description can be used for conversion.
    pub fn is_valid(&self) -> bool {
        self.width_pt > 0.0
            && self.height_pt > 0.0
            && self.scale_factor > 0.0
            && self.origin_x.is_finite()
            && self.origin_y.is_finite()
    }

    /// Pixel dimensions (points multiplied by the backing scale).
    pub fn pixel_width(&self) -> u32 {
        (self.width_pt * self.scale_factor).round().max(0.0) as u32
    }

    pub fn pixel_height(&self) -> u32 {
        (self.height_pt * self.scale_factor).round().max(0.0) as u32
    }

    /// Global point for a normalised position inside this display.
    ///
    /// Values outside 0..=1 are clamped: a controller that sends a slightly
    /// over-range value must not move the cursor onto another display.
    pub fn to_global(&self, normalised_x: f64, normalised_y: f64) -> (f64, f64) {
        let nx = normalised_x.clamp(0.0, 1.0);
        let ny = normalised_y.clamp(0.0, 1.0);
        (
            self.origin_x + nx * self.width_pt,
            self.origin_y + ny * self.height_pt,
        )
    }

    /// Global pixel coordinate (used by backends that think in pixels).
    pub fn to_global_pixels(&self, normalised_x: f64, normalised_y: f64) -> (i64, i64) {
        let (x, y) = self.to_global(normalised_x, normalised_y);
        (
            (x * self.scale_factor).round() as i64,
            (y * self.scale_factor).round() as i64,
        )
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.origin_x
            && y >= self.origin_y
            && x < self.origin_x + self.width_pt
            && y < self.origin_y + self.height_pt
    }
}

/// Axis-aligned rectangle in global points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The host's display arrangement.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DisplayLayout {
    displays: Vec<DisplayGeometry>,
}

impl DisplayLayout {
    /// Build a layout; displays are sorted by index so lookups are stable.
    pub fn new(mut displays: Vec<DisplayGeometry>) -> Self {
        displays.sort_by_key(|display| display.index);
        displays.retain(DisplayGeometry::is_valid);
        Self { displays }
    }

    /// A single-display layout for tests and simple hosts.
    pub fn single(width_pt: f64, height_pt: f64, scale_factor: f64) -> Self {
        Self::new(vec![DisplayGeometry::new(
            0,
            1,
            0.0,
            0.0,
            width_pt,
            height_pt,
            scale_factor,
        )])
    }

    pub fn displays(&self) -> &[DisplayGeometry] {
        &self.displays
    }

    pub fn len(&self) -> usize {
        self.displays.len()
    }

    pub fn is_empty(&self) -> bool {
        self.displays.is_empty()
    }

    pub fn get(&self, index: u8) -> Option<&DisplayGeometry> {
        self.displays.iter().find(|display| display.index == index)
    }

    /// The display whose origin is (0, 0), else the lowest index.
    pub fn primary(&self) -> Option<&DisplayGeometry> {
        self.displays
            .iter()
            .find(|display| display.origin_x == 0.0 && display.origin_y == 0.0)
            .or_else(|| self.displays.first())
    }

    /// Convert a normalised position on a display to global points.
    pub fn resolve_absolute(&self, display: u8, x: f64, y: f64) -> Result<(f64, f64)> {
        if !x.is_finite() || !y.is_finite() {
            return Err(EasyRemoteError::new(
                ErrorCode::InputUnsupportedEvent,
                "pointer coordinates must be finite",
            ));
        }
        let geometry = self.get(display).ok_or_else(|| {
            EasyRemoteError::new(
                ErrorCode::InputInjectionFailed,
                format!("display {display} is not available on this host"),
            )
            .with_detail(format!("known displays: {}", self.describe_indexes()))
        })?;
        Ok(geometry.to_global(x, y))
    }

    fn describe_indexes(&self) -> String {
        self.displays
            .iter()
            .map(|display| display.index.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Union of every display rectangle.
    pub fn bounds(&self) -> Option<Rect> {
        let first = self.displays.first()?;
        let mut min_x = first.origin_x;
        let mut min_y = first.origin_y;
        let mut max_x = first.origin_x + first.width_pt;
        let mut max_y = first.origin_y + first.height_pt;
        for display in &self.displays[1..] {
            min_x = min_x.min(display.origin_x);
            min_y = min_y.min(display.origin_y);
            max_x = max_x.max(display.origin_x + display.width_pt);
            max_y = max_y.max(display.origin_y + display.height_pt);
        }
        Some(Rect {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        })
    }

    /// Map a global point to 0..=1 inside the whole virtual desktop.
    ///
    /// Windows SendInput absolute coordinates are expressed this way
    /// (0..65535 across the virtual screen when VIRTUALDESK is set).
    pub fn to_virtual_fraction(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let bounds = self.bounds()?;
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return None;
        }
        Some((
            ((x - bounds.x) / bounds.width).clamp(0.0, 1.0),
            ((y - bounds.y) / bounds.height).clamp(0.0, 1.0),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_display_layout() -> DisplayLayout {
        DisplayLayout::new(vec![
            // Primary laptop panel, Retina.
            DisplayGeometry::new(0, 1, 0.0, 0.0, 1440.0, 900.0, 2.0),
            // External display to the left, taller and above the origin.
            DisplayGeometry::new(1, 2, -1920.0, -200.0, 1920.0, 1080.0, 1.0),
        ])
    }

    #[test]
    fn primary_display_maps_corners() {
        let layout = two_display_layout();
        assert_eq!(layout.len(), 2);
        assert_eq!(layout.primary().unwrap().index, 0);
        assert_eq!(layout.resolve_absolute(0, 0.0, 0.0).unwrap(), (0.0, 0.0));
        assert_eq!(
            layout.resolve_absolute(0, 1.0, 1.0).unwrap(),
            (1440.0, 900.0)
        );
        assert_eq!(
            layout.resolve_absolute(0, 0.5, 0.25).unwrap(),
            (720.0, 225.0)
        );
    }

    #[test]
    fn secondary_display_keeps_negative_origins() {
        let layout = two_display_layout();
        assert_eq!(
            layout.resolve_absolute(1, 0.0, 0.0).unwrap(),
            (-1920.0, -200.0)
        );
        assert_eq!(layout.resolve_absolute(1, 1.0, 1.0).unwrap(), (0.0, 880.0));
        assert_eq!(
            layout.resolve_absolute(1, 0.5, 0.5).unwrap(),
            (-960.0, 340.0)
        );
    }

    #[test]
    fn retina_scale_converts_to_pixels() {
        let layout = two_display_layout();
        let primary = layout.get(0).unwrap();
        assert_eq!(primary.pixel_width(), 2880);
        assert_eq!(primary.pixel_height(), 1800);
        assert_eq!(primary.to_global_pixels(0.5, 0.5), (1440, 900));
        let external = layout.get(1).unwrap();
        assert_eq!(external.pixel_width(), 1920);
    }

    #[test]
    fn out_of_range_coordinates_are_clamped() {
        let layout = two_display_layout();
        assert_eq!(
            layout.resolve_absolute(0, 1.5, -0.2).unwrap(),
            (1440.0, 0.0)
        );
    }

    #[test]
    fn unknown_display_is_rejected_with_8002() {
        let layout = two_display_layout();
        let err = layout.resolve_absolute(7, 0.5, 0.5).unwrap_err();
        assert_eq!(err.code, ErrorCode::InputInjectionFailed);
        assert!(err.detail.unwrap().contains("0, 1"));
    }

    #[test]
    fn non_finite_coordinates_are_rejected() {
        let layout = two_display_layout();
        let err = layout.resolve_absolute(0, f64::NAN, 0.0).unwrap_err();
        assert_eq!(err.code, ErrorCode::InputUnsupportedEvent);
    }

    #[test]
    fn virtual_bounds_include_negative_displays() {
        let layout = two_display_layout();
        let bounds = layout.bounds().unwrap();
        assert_eq!(bounds.x, -1920.0);
        assert_eq!(bounds.y, -200.0);
        assert_eq!(bounds.width, 3360.0);
        // The external display ends at y = -200 + 1080 = 880, the primary at
        // 900, so the union spans -200..=900.
        assert_eq!(bounds.height, 1100.0);
        let (fx, fy) = layout.to_virtual_fraction(-1920.0, -200.0).unwrap();
        assert_eq!((fx, fy), (0.0, 0.0));
        let (fx, fy) = layout.to_virtual_fraction(1440.0, 1080.0).unwrap();
        assert_eq!((fx, fy), (1.0, 1.0));
    }

    #[test]
    fn empty_layout_has_no_bounds_and_rejects_input() {
        let layout = DisplayLayout::default();
        assert!(layout.bounds().is_none());
        assert!(layout.to_virtual_fraction(0.0, 0.0).is_none());
        assert!(layout.primary().is_none());
        assert_eq!(
            layout.resolve_absolute(0, 0.0, 0.0).unwrap_err().code,
            ErrorCode::InputInjectionFailed
        );
    }

    #[test]
    fn invalid_display_geometry_is_dropped() {
        let layout = DisplayLayout::new(vec![
            DisplayGeometry::new(0, 1, 0.0, 0.0, 0.0, 900.0, 2.0),
            DisplayGeometry::new(1, 2, 0.0, 0.0, 800.0, 600.0, 1.0),
        ]);
        assert_eq!(layout.len(), 1);
        assert_eq!(layout.get(0), None);
        assert!(layout.get(1).is_some());
    }

    #[test]
    fn contains_uses_half_open_ranges() {
        let display = DisplayGeometry::new(0, 1, 0.0, 0.0, 100.0, 100.0, 1.0);
        assert!(display.contains(0.0, 0.0));
        assert!(display.contains(99.9, 99.9));
        assert!(!display.contains(100.0, 50.0));
        assert!(!display.contains(-0.1, 50.0));
    }
}
