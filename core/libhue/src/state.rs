use serde::{Deserialize, Serialize};

use crate::error::HueError;

pub const BRIGHTNESS_MIN: f64 = 0.0;
pub const BRIGHTNESS_MAX: f64 = 100.0;
pub const XY_MIN: f64 = 0.0;
pub const XY_MAX: f64 = 1.0;
pub const MIREK_MIN: u16 = 153;
pub const MIREK_MAX: u16 = 500;
pub const SPEED_MIN: f64 = 0.0;
pub const SPEED_MAX: f64 = 1.0;
pub const GRADIENT_POINTS_MIN: usize = 2;
pub const GRADIENT_POINTS_MAX: usize = 5;
pub const MAX_TRANSITION_DURATION_MS: u32 = 6_000_000;
pub const SIGNALING_DURATION_MAX_MS: u32 = 65_534_000;
pub const SIGNALING_COLORS_MIN: usize = 1;
pub const SIGNALING_COLORS_MAX: usize = 2;

fn validate_number(name: &str, value: f64, min: f64, max: f64) -> Result<(), HueError> {
    if value >= min && value <= max {
        Ok(())
    } else {
        Err(HueError::validation(format!(
            "{name} must be within {min} and {max}"
        )))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnState {
    on: bool,
}

impl OnState {
    pub fn new(on: bool) -> Self {
        Self { on }
    }

    pub fn on(&self) -> bool {
        self.on
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DimmingState {
    brightness: f64,
}

impl DimmingState {
    pub fn new(brightness: f64) -> Result<Self, HueError> {
        let state = Self { brightness };
        state.validate()?;
        Ok(state)
    }

    pub fn validate(&self) -> Result<(), HueError> {
        validate_number(
            "dimming brightness",
            self.brightness,
            BRIGHTNESS_MIN,
            BRIGHTNESS_MAX,
        )
    }

    pub fn brightness(&self) -> f64 {
        self.brightness
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaAction {
    Up,
    Down,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DimmingDelta {
    action: DeltaAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    brightness_delta: Option<f64>,
}

impl DimmingDelta {
    pub fn new(action: DeltaAction) -> Self {
        Self {
            action,
            brightness_delta: None,
        }
    }

    pub fn with_brightness_delta(mut self, brightness_delta: f64) -> Result<Self, HueError> {
        self.brightness_delta = Some(brightness_delta);
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if let Some(brightness_delta) = self.brightness_delta {
            validate_number(
                "dimming_delta brightness_delta",
                brightness_delta,
                BRIGHTNESS_MIN,
                BRIGHTNESS_MAX,
            )?;
        }
        Ok(())
    }

    pub fn action(&self) -> DeltaAction {
        self.action
    }

    pub fn brightness_delta(&self) -> Option<f64> {
        self.brightness_delta
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XyColor {
    x: f64,
    y: f64,
}

impl XyColor {
    pub fn new(x: f64, y: f64) -> Result<Self, HueError> {
        let color = Self { x, y };
        color.validate()?;
        Ok(color)
    }

    pub fn validate(&self) -> Result<(), HueError> {
        validate_number("color xy.x", self.x, XY_MIN, XY_MAX)?;
        validate_number("color xy.y", self.y, XY_MIN, XY_MAX)
    }

    pub fn x(&self) -> f64 {
        self.x
    }

    pub fn y(&self) -> f64 {
        self.y
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorState {
    xy: XyColor,
}

impl ColorState {
    pub fn new(xy: XyColor) -> Self {
        Self { xy }
    }

    pub fn validate(&self) -> Result<(), HueError> {
        self.xy.validate()
    }

    pub fn xy(&self) -> &XyColor {
        &self.xy
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorTemperatureState {
    mirek: u16,
}

impl ColorTemperatureState {
    pub fn new(mirek: u16) -> Result<Self, HueError> {
        let state = Self { mirek };
        state.validate()?;
        Ok(state)
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if (MIREK_MIN..=MIREK_MAX).contains(&self.mirek) {
            Ok(())
        } else {
            Err(HueError::validation(format!(
                "color_temperature mirek must be within {MIREK_MIN} and {MIREK_MAX}"
            )))
        }
    }

    pub fn mirek(&self) -> u16 {
        self.mirek
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradientMode {
    InterpolatedPalette,
    InterpolatedPaletteMirrored,
    RandomPixelated,
    SegmentedPalette,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradientPoint {
    color: ColorState,
}

impl GradientPoint {
    pub fn new(color: ColorState) -> Self {
        Self { color }
    }

    pub fn validate(&self) -> Result<(), HueError> {
        self.color.validate()
    }

    pub fn color(&self) -> &ColorState {
        &self.color
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradientState {
    points: Vec<GradientPoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<GradientMode>,
}

impl GradientState {
    pub fn new(points: Vec<GradientPoint>) -> Result<Self, HueError> {
        let state = Self { points, mode: None };
        state.validate()?;
        Ok(state)
    }

    pub fn with_mode(mut self, mode: GradientMode) -> Self {
        self.mode = Some(mode);
        self
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if !(GRADIENT_POINTS_MIN..=GRADIENT_POINTS_MAX).contains(&self.points.len()) {
            return Err(HueError::validation(format!(
                "gradient points must contain between {GRADIENT_POINTS_MIN} and {GRADIENT_POINTS_MAX} points"
            )));
        }
        for point in &self.points {
            point.validate()?;
        }
        Ok(())
    }

    pub fn points(&self) -> &[GradientPoint] {
        &self.points
    }

    pub fn mode(&self) -> Option<GradientMode> {
        self.mode
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Prism,
    Opal,
    Glisten,
    Sparkle,
    Fire,
    Candle,
    NoEffect,
    Underwater,
    Cosmos,
    Sunbeam,
    Enchant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectsState {
    effect: Effect,
}

impl EffectsState {
    pub fn new(effect: Effect) -> Self {
        Self { effect }
    }

    pub fn effect(&self) -> Effect {
        self.effect
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertAction {
    Breathe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertState {
    action: AlertAction,
}

impl AlertState {
    pub fn new(action: AlertAction) -> Self {
        Self { action }
    }

    pub fn action(&self) -> AlertAction {
        self.action
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicsState {
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed: Option<f64>,
}

impl DynamicsState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_duration(mut self, duration: u32) -> Self {
        self.duration = Some(duration);
        self
    }

    pub fn with_speed(mut self, speed: f64) -> Result<Self, HueError> {
        self.speed = Some(speed);
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if self.duration.is_none() && self.speed.is_none() {
            return Err(HueError::validation("dynamics must set duration or speed"));
        }
        if let Some(duration) = self.duration {
            if duration > MAX_TRANSITION_DURATION_MS {
                return Err(HueError::validation(format!(
                    "dynamics duration must be at most {MAX_TRANSITION_DURATION_MS} ms"
                )));
            }
        }
        if let Some(speed) = self.speed {
            validate_number("dynamics speed", speed, SPEED_MIN, SPEED_MAX)?;
        }
        Ok(())
    }

    pub fn duration_ms(&self) -> Option<u32> {
        self.duration
    }

    pub fn speed(&self) -> Option<f64> {
        self.speed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    NoSignal,
    OnOff,
    OnOffColor,
    Alternating,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalingState {
    signal: Signal,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<u32>,
    #[serde(rename = "color", skip_serializing_if = "Option::is_none")]
    colors: Option<Vec<ColorState>>,
}

impl SignalingState {
    pub fn new(signal: Signal) -> Self {
        Self {
            signal,
            duration: None,
            colors: None,
        }
    }

    pub fn with_duration(mut self, duration: u32) -> Result<Self, HueError> {
        self.duration = Some(duration);
        self.validate()?;
        Ok(self)
    }

    pub fn with_colors(mut self, colors: Vec<ColorState>) -> Result<Self, HueError> {
        self.colors = Some(colors);
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if let Some(duration) = self.duration {
            if duration > SIGNALING_DURATION_MAX_MS {
                return Err(HueError::validation(format!(
                    "signaling duration must be at most {SIGNALING_DURATION_MAX_MS} ms"
                )));
            }
        }
        if let Some(colors) = &self.colors {
            if !(SIGNALING_COLORS_MIN..=SIGNALING_COLORS_MAX).contains(&colors.len()) {
                return Err(HueError::validation(format!(
                    "signaling color must contain between {SIGNALING_COLORS_MIN} and {SIGNALING_COLORS_MAX} colors"
                )));
            }
            for color in colors {
                color.validate()?;
            }
        }
        Ok(())
    }

    pub fn signal(&self) -> Signal {
        self.signal
    }

    pub fn duration(&self) -> Option<u32> {
        self.duration
    }

    pub fn colors(&self) -> Option<&[ColorState]> {
        self.colors.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecallAction {
    Active,
    DynamicPalette,
    Static,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneRecall {
    action: RecallAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimming: Option<DimmingState>,
}

impl SceneRecall {
    pub fn new(action: RecallAction) -> Self {
        Self {
            action,
            duration: None,
            dimming: None,
        }
    }

    pub fn with_duration(mut self, duration: u32) -> Self {
        self.duration = Some(duration);
        self
    }

    pub fn with_dimming(mut self, dimming: DimmingState) -> Self {
        self.dimming = Some(dimming);
        self
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if let Some(duration) = self.duration {
            if duration > MAX_TRANSITION_DURATION_MS {
                return Err(HueError::validation(format!(
                    "scene recall duration must be at most {MAX_TRANSITION_DURATION_MS} ms"
                )));
            }
        }
        if let Some(dimming) = &self.dimming {
            dimming.validate()?;
        }
        Ok(())
    }

    pub fn action(&self) -> RecallAction {
        self.action
    }

    pub fn duration(&self) -> Option<u32> {
        self.duration
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightState {
    #[serde(skip_serializing_if = "Option::is_none")]
    on: Option<OnState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimming: Option<DimmingState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimming_delta: Option<DimmingDelta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<ColorState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gradient: Option<GradientState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effects: Option<EffectsState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alert: Option<AlertState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dynamics: Option<DynamicsState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signaling: Option<SignalingState>,
}

impl LightState {
    pub fn new() -> Self {
        Self {
            on: None,
            dimming: None,
            dimming_delta: None,
            color: None,
            color_temperature: None,
            gradient: None,
            effects: None,
            alert: None,
            dynamics: None,
            signaling: None,
        }
    }

    pub fn with_on(mut self, on: bool) -> Self {
        self.on = Some(OnState::new(on));
        self
    }

    pub fn with_dimming(mut self, dimming: DimmingState) -> Self {
        self.dimming = Some(dimming);
        self
    }

    pub fn with_dimming_delta(mut self, dimming_delta: DimmingDelta) -> Self {
        self.dimming_delta = Some(dimming_delta);
        self
    }

    pub fn with_color(mut self, color: ColorState) -> Self {
        self.color = Some(color);
        self
    }

    pub fn with_color_temperature(mut self, color_temperature: ColorTemperatureState) -> Self {
        self.color_temperature = Some(color_temperature);
        self
    }

    pub fn with_gradient(mut self, gradient: GradientState) -> Self {
        self.gradient = Some(gradient);
        self
    }

    pub fn with_effects(mut self, effects: EffectsState) -> Self {
        self.effects = Some(effects);
        self
    }

    pub fn with_alert(mut self, alert: AlertState) -> Self {
        self.alert = Some(alert);
        self
    }

    pub fn with_dynamics(mut self, dynamics: DynamicsState) -> Self {
        self.dynamics = Some(dynamics);
        self
    }

    pub fn with_signaling(mut self, signaling: SignalingState) -> Self {
        self.signaling = Some(signaling);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.on.is_none()
            && self.dimming.is_none()
            && self.dimming_delta.is_none()
            && self.color.is_none()
            && self.color_temperature.is_none()
            && self.gradient.is_none()
            && self.effects.is_none()
            && self.alert.is_none()
            && self.dynamics.is_none()
            && self.signaling.is_none()
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if self.is_empty() {
            return Err(HueError::validation(
                "light state must set at least one field",
            ));
        }
        if self.dimming.is_some() && self.dimming_delta.is_some() {
            return Err(HueError::validation(
                "dimming and dimming_delta are mutually exclusive",
            ));
        }
        if self.color.is_some() && self.color_temperature.is_some() {
            return Err(HueError::validation(
                "color and color_temperature are mutually exclusive",
            ));
        }
        if let Some(dimming) = &self.dimming {
            dimming.validate()?;
        }
        if let Some(dimming_delta) = &self.dimming_delta {
            dimming_delta.validate()?;
        }
        if let Some(color) = &self.color {
            color.validate()?;
        }
        if let Some(color_temperature) = &self.color_temperature {
            color_temperature.validate()?;
        }
        if let Some(gradient) = &self.gradient {
            gradient.validate()?;
        }
        if let Some(dynamics) = &self.dynamics {
            dynamics.validate()?;
        }
        if let Some(signaling) = &self.signaling {
            signaling.validate()?;
        }
        Ok(())
    }

    pub fn on(&self) -> Option<&OnState> {
        self.on.as_ref()
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }

    pub fn dimming_delta(&self) -> Option<&DimmingDelta> {
        self.dimming_delta.as_ref()
    }

    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn gradient(&self) -> Option<&GradientState> {
        self.gradient.as_ref()
    }

    pub fn effects(&self) -> Option<&EffectsState> {
        self.effects.as_ref()
    }

    pub fn alert(&self) -> Option<&AlertState> {
        self.alert.as_ref()
    }

    pub fn dynamics(&self) -> Option<&DynamicsState> {
        self.dynamics.as_ref()
    }

    pub fn signaling(&self) -> Option<&SignalingState> {
        self.signaling.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupedLightState {
    #[serde(skip_serializing_if = "Option::is_none")]
    on: Option<OnState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimming: Option<DimmingState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimming_delta: Option<DimmingDelta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<ColorState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alert: Option<AlertState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dynamics: Option<DynamicsState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signaling: Option<SignalingState>,
}

impl GroupedLightState {
    pub fn new() -> Self {
        Self {
            on: None,
            dimming: None,
            dimming_delta: None,
            color: None,
            color_temperature: None,
            alert: None,
            dynamics: None,
            signaling: None,
        }
    }

    pub fn with_on(mut self, on: bool) -> Self {
        self.on = Some(OnState::new(on));
        self
    }

    pub fn with_dimming(mut self, dimming: DimmingState) -> Self {
        self.dimming = Some(dimming);
        self
    }

    pub fn with_dimming_delta(mut self, dimming_delta: DimmingDelta) -> Self {
        self.dimming_delta = Some(dimming_delta);
        self
    }

    pub fn with_color(mut self, color: ColorState) -> Self {
        self.color = Some(color);
        self
    }

    pub fn with_color_temperature(mut self, color_temperature: ColorTemperatureState) -> Self {
        self.color_temperature = Some(color_temperature);
        self
    }

    pub fn with_alert(mut self, alert: AlertState) -> Self {
        self.alert = Some(alert);
        self
    }

    pub fn with_dynamics(mut self, dynamics: DynamicsState) -> Self {
        self.dynamics = Some(dynamics);
        self
    }

    pub fn with_signaling(mut self, signaling: SignalingState) -> Self {
        self.signaling = Some(signaling);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.on.is_none()
            && self.dimming.is_none()
            && self.dimming_delta.is_none()
            && self.color.is_none()
            && self.color_temperature.is_none()
            && self.alert.is_none()
            && self.dynamics.is_none()
            && self.signaling.is_none()
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if self.is_empty() {
            return Err(HueError::validation(
                "grouped light state must set at least one field",
            ));
        }
        if self.dimming.is_some() && self.dimming_delta.is_some() {
            return Err(HueError::validation(
                "dimming and dimming_delta are mutually exclusive",
            ));
        }
        if self.color.is_some() && self.color_temperature.is_some() {
            return Err(HueError::validation(
                "color and color_temperature are mutually exclusive",
            ));
        }
        if let Some(dynamics) = &self.dynamics {
            if dynamics.speed().is_some() {
                return Err(HueError::validation(
                    "grouped light dynamics supports duration only",
                ));
            }
            dynamics.validate()?;
        }
        if let Some(dimming) = &self.dimming {
            dimming.validate()?;
        }
        if let Some(dimming_delta) = &self.dimming_delta {
            dimming_delta.validate()?;
        }
        if let Some(color) = &self.color {
            color.validate()?;
        }
        if let Some(color_temperature) = &self.color_temperature {
            color_temperature.validate()?;
        }
        if let Some(signaling) = &self.signaling {
            signaling.validate()?;
        }
        Ok(())
    }

    pub fn on(&self) -> Option<&OnState> {
        self.on.as_ref()
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }

    pub fn dimming_delta(&self) -> Option<&DimmingDelta> {
        self.dimming_delta.as_ref()
    }

    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn alert(&self) -> Option<&AlertState> {
        self.alert.as_ref()
    }

    pub fn dynamics(&self) -> Option<&DynamicsState> {
        self.dynamics.as_ref()
    }

    pub fn signaling(&self) -> Option<&SignalingState> {
        self.signaling.as_ref()
    }
}
