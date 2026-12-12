use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use smithay::input::keyboard::{Keysym, ModifiersState};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub input: Input,
    pub desktop: Desktop,
    pub headless: Headless,
    pub outputs: BTreeMap<String, OutputConfig>,
    pub visual: Visual,
    pub binds: BTreeMap<String, String>,
    pub startup: Vec<String>,
    pub hooks: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    pub modifier: String,
    pub layouts: String,
    pub options: String,
    pub repeat_rate: i32,
    pub repeat_delay: i32,
    pub focus_follows_mouse: bool,
}

impl Default for Input {
    fn default() -> Self {
        Self {
            modifier: "Super".into(),
            layouts: "us,ru".into(),
            options: "grp:alt_shift_toggle,caps:hyper".into(),
            repeat_rate: 30,
            repeat_delay: 300,
            focus_follows_mouse: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Desktop {
    pub default_zoom: f64,
    pub min_zoom: f64,
    pub max_zoom: f64,
    pub pan_step: f64,
    pub zoom_step: f64,
    pub gap: f64,
    pub snap_distance: f64,
    pub hot_corner_size: f64,
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            default_zoom: 1.0,
            min_zoom: 0.05,
            max_zoom: 8.0,
            pan_step: 180.0,
            zoom_step: 1.15,
            gap: 8.0,
            snap_distance: 24.0,
            hot_corner_size: 2.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Visual {
    pub background: [f32; 4],
    pub border: [f32; 4],
    pub border_width: i32,
    pub opacity: f32,
    pub radius: f32,
    pub shader: Option<PathBuf>,
    pub animated: bool,
    pub background_shader: Option<PathBuf>,
    pub overlay_shader: Option<PathBuf>,
    pub event_shaders: BTreeMap<String, PathBuf>,
    pub header: [f32; 4],
    pub close_button: [f32; 4],
    pub maximize_button: [f32; 4],
}

impl Default for Visual {
    fn default() -> Self {
        Self {
            background: [0.025, 0.035, 0.055, 1.0],
            border: [0.4, 0.7, 1.0, 1.0],
            border_width: 2,
            opacity: 1.0,
            radius: 12.0,
            shader: None,
            animated: false,
            background_shader: None,
            overlay_shader: None,
            event_shaders: BTreeMap::new(),
            header: [0.09, 0.12, 0.18, 1.0],
            close_button: [0.85, 0.25, 0.32, 1.0],
            maximize_button: [0.28, 0.65, 0.46, 1.0],
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let document: toml::Value = toml::from_str(include_str!("../config/default.toml"))
            .expect("embedded configuration must be valid");
        Self {
            input: Input::default(),
            headless: Headless::default(),
            outputs: BTreeMap::new(),
            desktop: Desktop::default(),
            visual: Visual::default(),
            binds: document["binds"]
                .clone()
                .try_into()
                .expect("embedded bindings"),
            startup: Vec::new(),
            hooks: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let explicit = path.is_some();
        let path = path.map(Path::to_path_buf).unwrap_or_else(default_path);
        let mut config: Self = if explicit || path.exists() {
            toml::from_str(
                &std::fs::read_to_string(&path)
                    .with_context(|| format!("read {}", path.display()))?,
            )
            .with_context(|| format!("parse {}", path.display()))?
        } else {
            Self::default()
        };
        config
            .visual
            .resolve_paths(path.parent().unwrap_or(Path::new(".")));
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        let d = &self.desktop;
        ensure!(
            [
                d.default_zoom,
                d.min_zoom,
                d.max_zoom,
                d.pan_step,
                d.zoom_step,
                d.gap,
                d.snap_distance,
                d.hot_corner_size
            ]
            .iter()
            .all(|v| v.is_finite()),
            "desktop values must be finite"
        );
        ensure!(
            d.min_zoom > 0.0 && d.min_zoom <= d.default_zoom && d.default_zoom <= d.max_zoom,
            "expected 0 < min_zoom <= default_zoom <= max_zoom"
        );
        ensure!(
            d.min_zoom >= f64::from(f32::MIN_POSITIVE)
                && d.max_zoom <= f64::from(f32::MAX)
                && (d.pan_step / d.min_zoom).is_finite()
                && (d.snap_distance / d.min_zoom).is_finite(),
            "desktop zoom and distances exceed renderer precision"
        );
        ensure!(
            d.pan_step > 0.0
                && d.zoom_step > 1.0
                && d.gap >= 0.0
                && d.snap_distance >= 0.0
                && d.hot_corner_size >= 0.0,
            "invalid desktop distances"
        );
        ensure!(
            self.input.repeat_rate >= 0 && self.input.repeat_delay >= 0,
            "invalid keyboard repeat"
        );
        ensure!(
            self.headless.width > 0
                && self.headless.width <= 16384
                && self.headless.height > 0
                && self.headless.height <= 16384
                && (1..=1000).contains(&self.headless.refresh),
            "invalid virtual output dimensions or refresh rate"
        );
        self.visual.validate()?;
        for (name, output) in &self.outputs {
            ensure!(
                output.refresh.is_finite() && output.refresh > 0.0,
                "invalid output refresh rate for {name}"
            );
            output
                .validate_mode(output.width, output.height)
                .with_context(|| format!("invalid output geometry for {name}"))?;
        }
        Binding::parse(&format!("{}+a", self.input.modifier))?;
        for (binding, action) in &self.binds {
            Binding::with_modifier(binding, &self.input.modifier)?;
            ensure!(
                !shell_words::split(action)?.is_empty(),
                "empty action for {binding}"
            );
        }
        Ok(())
    }

    pub fn bindings(&self) -> Result<Vec<(Binding, String)>> {
        self.binds
            .iter()
            .map(|(b, a)| Ok((Binding::with_modifier(b, &self.input.modifier)?, a.clone())))
            .collect()
    }
}

impl Visual {
    fn resolve_paths(&mut self, base: &Path) {
        for path in self
            .shader
            .iter_mut()
            .chain(&mut self.background_shader)
            .chain(&mut self.overlay_shader)
            .chain(self.event_shaders.values_mut())
        {
            if path.is_relative() && !path.to_string_lossy().starts_with("builtin:") {
                *path = base.join(&*path);
            }
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.background
                .iter()
                .chain(&self.border)
                .chain(&self.header)
                .chain(&self.close_button)
                .chain(&self.maximize_button)
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
            "colors must be between 0 and 1"
        );
        ensure!(
            self.opacity.is_finite() && (0.0..=1.0).contains(&self.opacity),
            "opacity must be between 0 and 1"
        );
        ensure!(
            self.radius.is_finite() && self.radius >= 0.0 && self.border_width >= 0,
            "invalid radius or border width"
        );
        Ok(())
    }

    pub fn preset(name: &str) -> Result<Self> {
        let text = match name {
            "minimal" => include_str!("../themes/minimal.toml").to_owned(),
            "glass" | "macos" => include_str!("../themes/glass.toml").to_owned(),
            "neon" => include_str!("../themes/neon.toml").to_owned(),
            path => std::fs::read_to_string(path)
                .with_context(|| format!("read visual preset {path}"))?,
        };
        let mut visual: Self = toml::from_str(&text)?;
        if !["minimal", "glass", "macos", "neon"].contains(&name) {
            visual.resolve_paths(Path::new(name).parent().unwrap_or(Path::new(".")));
        }
        visual.validate()?;
        Ok(visual)
    }
}

pub fn default_path() -> PathBuf {
    config_path(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn config_path(xdg_config_home: Option<&std::ffi::OsStr>, home: Option<&std::ffi::OsStr>) -> PathBuf {
    xdg_config_home
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(home.unwrap_or_default()).join(".config"))
        .join("flacy/config.toml")
}

#[derive(Debug, Clone)]
pub struct Binding {
    logo: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    key: String,
}

impl Binding {
    fn with_modifier(value: &str, modifier: &str) -> Result<Self> {
        let Some((prefix, key)) = value.rsplit_once('+') else {
            return Self::parse(value);
        };
        let prefix = prefix
            .split('+')
            .map(|part| {
                if part.eq_ignore_ascii_case("mod") {
                    modifier
                } else {
                    part
                }
            })
            .collect::<Vec<_>>()
            .join("+");
        Self::parse(&format!("{prefix}+{key}"))
    }

    pub fn parse(value: &str) -> Result<Self> {
        let mut parts = value.split('+').collect::<Vec<_>>();
        let name = parts.pop().context("empty binding")?;
        ensure!(!name.is_empty(), "empty key in {value}");
        let symbol =
            xkbcommon::xkb::keysym_from_name(name, xkbcommon::xkb::KEYSYM_CASE_INSENSITIVE);
        ensure!(symbol != Keysym::NoSymbol, "unknown key {name} in {value}");
        let key = xkbcommon::xkb::keysym_get_name(symbol).to_ascii_lowercase();
        let mut b = Self {
            logo: false,
            ctrl: false,
            alt: false,
            shift: false,
            key,
        };
        for modifier in parts {
            match modifier.to_ascii_lowercase().as_str() {
                "super" | "mod" => b.logo = true,
                "ctrl" => b.ctrl = true,
                "alt" => b.alt = true,
                "shift" => b.shift = true,
                _ => anyhow::bail!("unknown modifier {modifier}"),
            }
        }
        Ok(b)
    }

    pub fn matches(&self, mods: ModifiersState, key: Keysym) -> bool {
        self.logo == mods.logo
            && self.ctrl == mods.ctrl
            && self.alt == mods.alt
            && self.shift == mods.shift
            && self.key == xkbcommon::xkb::keysym_get_name(key).to_ascii_lowercase()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Headless {
    pub width: i32,
    pub height: i32,
    pub refresh: i32,
}
impl Default for Headless {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            refresh: 60,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputConfig {
    pub width: i32,
    pub height: i32,
    pub refresh: f64,
    pub scale: f64,
    pub x: i32,
    pub y: i32,
}
impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            refresh: 60.0,
            scale: 1.0,
            x: 0,
            y: 0,
        }
    }
}

impl OutputConfig {
    /// Validate the selected mode as well as the requested one, since DRM can
    /// fall back to a different mode when the requested dimensions are absent.
    pub fn validate_mode(&self, width: i32, height: i32) -> Result<()> {
        ensure!(
            width > 0 && height > 0 && self.scale.is_finite() && self.scale > 0.0,
            "invalid output mode or scale"
        );
        let width = f64::from(width) / self.scale;
        let height = f64::from(height) / self.scale;
        ensure!(
            self.scale.ceil() <= f64::from(i32::MAX)
                && (1.0..=f64::from(i32::MAX)).contains(&width)
                && (1.0..=f64::from(i32::MAX)).contains(&height)
                && f64::from(self.x) + width.ceil() <= f64::from(i32::MAX)
                && f64::from(self.y) + height.ceil() <= f64::from(i32::MAX),
            "output logical geometry or scale exceeds protocol limits"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_and_presets_validate() {
        let config: Config = toml::from_str(include_str!("../config/default.toml")).unwrap();
        config.validate().unwrap();
        for name in ["minimal", "glass", "macos", "neon"] {
            Visual::preset(name).unwrap();
        }
    }

    #[test]
    fn binding_typos_are_rejected() {
        for binding in ["Super+Retrun", "Super+", "Supr+Return"] {
            assert!(Binding::parse(binding).is_err(), "{binding}");
        }
        let binding = Binding::parse("Super+Return").unwrap();
        let modifiers = ModifiersState {
            logo: true,
            ..Default::default()
        };
        assert!(binding.matches(modifiers, Keysym::Return));
        assert!(!binding.matches(modifiers, Keysym::Escape));
    }

    #[test]
    fn mod_placeholder_is_case_insensitive_and_supports_multiple_modifiers() {
        for spelling in ["Mod", "mod", "MOD"] {
            let binding =
                Binding::with_modifier(&format!("{spelling}+Shift+Return"), "Ctrl+Alt").unwrap();
            let modifiers = ModifiersState {
                ctrl: true,
                alt: true,
                shift: true,
                ..Default::default()
            };
            assert!(binding.matches(modifiers, Keysym::Return));
        }
    }

    #[test]
    fn unrepresentable_zoom_and_output_geometry_are_rejected() {
        for contents in [
            "[desktop]\nmin_zoom = 1e-300",
            "[desktop]\nmax_zoom = 1e300",
            "[desktop]\npan_step = 1e308",
            "[outputs.test]\nscale = 1e-300",
            "[outputs.test]\nscale = 1e300",
            "[outputs.test]\nscale = 4096.0",
            "[outputs.test]\nx = 2147483647",
            "[outputs.test]\ny = 2147483647",
        ] {
            assert!(
                toml::from_str::<Config>(contents)
                    .unwrap()
                    .validate()
                    .is_err(),
                "{contents}"
            );
        }
        let config: Config =
            toml::from_str("[outputs.test]\nscale = 1.25\nx = -1920\ny = -1080").unwrap();
        config.validate().unwrap();
    }

    #[test]
    fn selected_output_mode_is_validated_independently_of_requested_dimensions() {
        let config: Config =
            toml::from_str("[outputs.test]\nwidth = 1\nheight = 1\nscale = 1e-9")
                .unwrap();
        config.validate().unwrap();
        let output = &config.outputs["test"];
        assert!(output.validate_mode(1920, 1080).is_err());
        assert!(output.validate_mode(0, 1080).is_err());
        assert!(output.validate_mode(1920, -1).is_err());

        let output = OutputConfig {
            scale: 1.25,
            x: -1920,
            y: -1080,
            ..OutputConfig::default()
        };
        output.validate_mode(3840, 2160).unwrap();
        let output = OutputConfig {
            x: i32::MAX - 1920,
            ..OutputConfig::default()
        };
        output.validate_mode(1920, 1080).unwrap();
        assert!(output.validate_mode(3840, 2160).is_err());
    }

    #[test]
    fn default_config_directory_requires_an_absolute_xdg_path() {
        use std::ffi::OsStr;

        let home = Some(OsStr::new("/home/test user"));
        let fallback = Path::new("/home/test user/.config/flacy/config.toml");
        for xdg in [None, Some(OsStr::new("")), Some(OsStr::new("relative"))] {
            assert_eq!(config_path(xdg, home), fallback);
        }
        assert_eq!(
            config_path(Some(OsStr::new("/tmp/config")), home),
            Path::new("/tmp/config/flacy/config.toml")
        );
        assert_eq!(
            config_path(Some(OsStr::new("/tmp/config")), None),
            Path::new("/tmp/config/flacy/config.toml")
        );
    }

    #[test]
    fn partial_config_keeps_defaults_and_rejects_unsafe_values() {
        let config: Config = toml::from_str("[desktop]\ngap = 12.0").unwrap();
        config.validate().unwrap();
        assert_eq!(config.desktop.gap, 12.0);
        assert_eq!(config.desktop.default_zoom, 1.0);
        assert!(!config.binds.is_empty());
        assert!(toml::from_str::<Config>("[desktop]\nzoom_typo = 2.0").is_err());
        for contents in [
            "[desktop]\nmin_zoom = 0.0",
            "[desktop]\nzoom_step = nan",
            "[visual]\nopacity = 2.0",
            "[headless]\nwidth = 0",
        ] {
            assert!(
                toml::from_str::<Config>(contents)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
    }
}
