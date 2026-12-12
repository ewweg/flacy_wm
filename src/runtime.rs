use crate::{
    AnvilState,
    config::{Binding, Config, Visual},
    scene::{Camera, Scene, Side},
    shell::{FullscreenSurface, WindowElement},
    state::Backend,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use smithay::{
    backend::input::{ButtonState, InputTime, KeyState},
    input::{
        keyboard::{FilterResult, Keycode, Keysym, XkbConfig},
        pointer::ButtonEvent,
    },
    reexports::calloop::timer::{TimeoutAction, Timer},
    utils::{IsAlive, Logical, Point, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        shell::xdg::{ToplevelSurface, XdgShellHandler, XdgToplevelSurfaceData},
    },
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{OnceLock, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub config: Option<PathBuf>,
    pub socket: Option<PathBuf>,
    pub name: String,
    pub startup: Option<String>,
    pub isolated: bool,
    pub mod_key: Option<String>,
    pub macro_script: Option<String>,
    pub native_session: bool,
}
pub static SETTINGS: OnceLock<Settings> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct WindowView {
    pub id: u64,
    pub zoom: f64,
    pub screen: Point<i32, Logical>,
    pub opacity: f32,
    pub fullscreen: bool,
}

#[derive(Debug)]
pub struct Runtime {
    pub config: Config,
    pub effects: crate::effects::SharedEffects,
    pub bindings: Vec<(Binding, String)>,
    pub scene: Scene,
    pub socket: Option<PathBuf>,
    pub(crate) socket_guard: Option<crate::ipc::SocketGuard>,
    pub children: Vec<Child>,
    pub started: Instant,
    pub startup_done: bool,
    text_input_active: bool,
    text_input_cancelled: bool,
    pub(crate) injected_keys: BTreeMap<Keysym, Keycode>,
    pub drag: Option<Drag>,
    pub last_pointer: Point<f64, Logical>,
    pub corner_active: bool,
    pub pointer_focus_dirty: bool,
    pub last_focus: Option<u64>,
    pub event: f32,
    pub event_started: Instant,
    pub revision: u64,
}

#[derive(Debug, Clone)]
pub struct Drag {
    pub window: Option<u64>,
    pub button: u32,
    pub pointer: Point<f64, Logical>,
    pub moved: bool,
    pub cancelled: bool,
}

impl Default for Runtime {
    fn default() -> Self {
        let mut config = Config::load(SETTINGS.get().and_then(|s| s.config.as_deref()))
            .expect("configuration was validated at startup");
        if let Some(key) = SETTINGS.get().and_then(|s| s.mod_key.clone()) {
            config.input.modifier = key;
        }
        let bindings = config.bindings().expect("validated bindings");
        let mut scene = Scene::default();
        scene.camera.zoom = config.desktop.default_zoom;
        Self {
            effects: std::rc::Rc::new(RefCell::new(crate::effects::Effects::new(
                config.visual.clone(),
            ))),
            config,
            bindings,
            scene,
            socket: None,
            socket_guard: None,
            children: Vec::new(),
            started: Instant::now(),
            startup_done: false,
            text_input_active: false,
            text_input_cancelled: false,
            injected_keys: BTreeMap::new(),
            drag: None,
            last_pointer: (0.0, 0.0).into(),
            corner_active: false,
            pointer_focus_dirty: true,
            last_focus: None,
            event: 0.0,
            event_started: Instant::now(),
            revision: 1,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FullscreenRestore {
    pub size: smithay::utils::Size<i32, Logical>,
    pub decorated: bool,
}

impl WindowElement {
    pub fn is_mapped(&self) -> bool {
        self.wl_surface().is_some_and(|surface| {
            smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |state| {
                state.buffer().is_some()
            })
            .unwrap_or(false)
        })
    }

    pub fn save_fullscreen(&self) {
        self.user_data()
            .insert_if_missing(|| RefCell::new(None::<FullscreenRestore>));
        let mut saved = self
            .user_data()
            .get::<RefCell<Option<FullscreenRestore>>>()
            .unwrap()
            .borrow_mut();
        if saved.is_none() {
            *saved = Some(FullscreenRestore {
                size: self.0.geometry().size,
                decorated: self.decoration_state().is_ssd,
            });
        }
        self.set_ssd(false);
    }
    pub fn restore_fullscreen(&self) -> Option<FullscreenRestore> {
        let saved = self
            .user_data()
            .get::<RefCell<Option<FullscreenRestore>>>()?
            .borrow_mut()
            .take()?;
        self.set_ssd(saved.decorated);
        Some(saved)
    }

    pub fn view(&self) -> Option<std::cell::RefMut<'_, WindowView>> {
        self.user_data()
            .get::<RefCell<WindowView>>()
            .map(|v| v.borrow_mut())
    }
    pub fn zoom(&self) -> f64 {
        self.view().map_or(1.0, |v| v.zoom)
    }
    pub fn id(&self) -> Option<u64> {
        self.view().map(|v| v.id)
    }
    pub fn native_size(&self) -> [f64; 2] {
        let mut size = self.0.geometry().size;
        if self.decoration_state().is_ssd {
            size.h += crate::shell::ssd::HEADER_BAR_HEIGHT;
        }
        [f64::from(size.w.max(1)), f64::from(size.h.max(1))]
    }
}

impl<B: Backend> AnvilState<B> {
    pub(crate) fn update_session_environment(&mut self) {
        let settings = SETTINGS.get().cloned().unwrap_or_default();
        if settings.native_session
            && std::env::var_os("FLACY_SESSION_MANAGED").is_some_and(|value| value == "1")
            && let Err(error) = self.spawn_command("flacy-session-ready", None)
        {
            tracing::warn!(%error, "session activation environment update failed");
        }
    }

    pub fn start_flacy(&mut self) -> Result<()> {
        let settings = SETTINGS.get().cloned().unwrap_or_default();
        let name = if settings.name.is_empty() {
            "main"
        } else {
            &settings.name
        };
        let path = crate::ipc::install(self, name).context("start IPC")?;
        tracing::info!(socket = %path.display(), "Flacy IPC ready");
        self.flacy.socket = Some(path);
        #[cfg(feature = "xwayland")]
        let xwayland_starting = self.xwayland_starting;
        #[cfg(not(feature = "xwayland"))]
        let xwayland_starting = false;
        if !xwayland_starting {
            self.update_session_environment();
        }
        Ok(())
    }

    pub fn focused_id(&self) -> Option<u64> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.space
            .elements()
            .find(|w| {
                w.is_mapped() && crate::focus::KeyboardFocusTarget::from((*w).clone()) == focus
            })
            .and_then(WindowElement::id)
            .filter(|id| self.flacy.scene.windows.contains_key(id))
    }

    pub fn window_by_id(&self, id: u64) -> Option<WindowElement> {
        self.flacy.scene.windows.get(&id)?;
        self.space
            .elements()
            .find(|w| w.is_mapped() && w.id() == Some(id))
            .cloned()
    }

    pub fn flacy_tick(&mut self) {
        {
            let mut effects = self.flacy.effects.borrow_mut();
            if effects.visual != self.flacy.config.visual {
                effects.visual = self.flacy.config.visual.clone();
                effects.generation += 1;
            }
            effects.revision = self.flacy.revision;
            effects.time = self.flacy.started.elapsed().as_secs_f32();
            effects.event = self.flacy.event;
            effects.progress = (self.flacy.event_started.elapsed().as_secs_f32() / 0.25).min(1.0);
            effects.zoom = self.flacy.scene.camera.zoom as f32;
        }
        for output in self.space.outputs() {
            output
                .user_data()
                .insert_if_missing(|| self.flacy.effects.clone());
        }
        let windows = self
            .space
            .elements()
            .filter(|w| w.is_mapped())
            .cloned()
            .collect::<Vec<_>>();
        let mut alive = std::collections::BTreeSet::new();
        let mut added = Vec::new();
        for window in &windows {
            let size = window.native_size();
            if window
                .id()
                .is_none_or(|id| !self.flacy.scene.windows.contains_key(&id))
            {
                let offset = (self.flacy.scene.windows.len() % 8) as f64 * 40.0;
                let screen = self.space.element_location(window).unwrap_or_default();
                #[cfg(feature = "xwayland")]
                let positioned = window.0.x11_surface().is_some_and(|surface| {
                    !surface.is_override_redirect() && surface.is_maximized()
                });
                #[cfg(not(feature = "xwayland"))]
                let positioned = false;
                let placement = if positioned {
                    [f64::from(screen.x), f64::from(screen.y)]
                } else {
                    [64.0 + offset, 64.0 + offset]
                };
                let pos = self.flacy.scene.camera.world(placement);
                let id = self.flacy.scene.add(pos, size);
                let view = WindowView {
                    id,
                    zoom: 1.0,
                    screen,
                    opacity: 1.0,
                    fullscreen: false,
                };
                if let Some(mut existing) = window.view() {
                    *existing = view;
                } else {
                    window.user_data().insert_if_missing(|| RefCell::new(view));
                }
                window
                    .user_data()
                    .insert_if_missing(|| self.flacy.effects.clone());
                added.push(id);
                self.flacy.pointer_focus_dirty = true;
            }
            let view = window.view().unwrap();
            let was_fullscreen = view.fullscreen;
            alive.insert(view.id);
            let fullscreen = self.space.outputs().any(|o| {
                o.user_data()
                    .get::<FullscreenSurface>()
                    .and_then(|f| f.get())
                    .as_ref()
                    == Some(window)
            });
            if fullscreen || was_fullscreen {
                continue;
            }
            let actual = self.space.element_location(window).unwrap_or(view.screen);
            if actual != view.screen && self.flacy.drag.is_none() {
                let delta = (actual - view.screen).to_f64();
                self.flacy
                    .scene
                    .move_group(view.id, [delta.x / view.zoom, delta.y / view.zoom]);
            }
            let node = self.flacy.scene.windows.get_mut(&view.id).unwrap();
            if node.width != size[0] || node.height != size[1] {
                node.width = size[0];
                node.height = size[1];
                self.flacy
                    .scene
                    .reflow(view.id, self.flacy.config.desktop.gap);
            }
        }
        let removed = self
            .flacy
            .scene
            .windows
            .keys()
            .filter(|id| !alive.contains(id))
            .copied()
            .collect::<Vec<_>>();
        for id in removed {
            if let Some(drag) = self.flacy.drag.as_mut()
                && drag.window == Some(id)
            {
                // Keep consuming this button until release, without moving the camera
                // or forwarding an unmatched release to a different client.
                drag.cancelled = true;
            }
            self.flacy.scene.remove(id);
            self.flacy.pointer_focus_dirty = true;
            self.emit("close");
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus().is_some_and(|focus| {
            self.space.elements().any(|window| {
                !window.is_mapped()
                    && crate::focus::KeyboardFocusTarget::from(window.clone()) == focus
            })
        }) {
            keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        }
        self.project_windows();
        for id in added {
            self.focus_window(id, false);
            self.emit("open");
        }
        let focus = self.focused_id();
        if focus != self.flacy.last_focus {
            self.flacy.last_focus = focus;
            self.emit("focus");
        }

        if self.flacy.pointer_focus_dirty {
            self.refresh_pointer_focus();
        }

        // Reap without blocking the compositor thread.
        self.flacy
            .children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        if !self.flacy.startup_done && self.flacy.started.elapsed().as_millis() > 500 {
            self.flacy.startup_done = true;
            let mut commands = self.flacy.config.startup.clone();
            if let Some(command) = SETTINGS.get().and_then(|s| s.startup.clone()) {
                commands.push(command);
            }
            if let Some(script) = SETTINGS.get().and_then(|s| s.macro_script.clone()) {
                commands.push(script);
            }
            for command in commands {
                if let Err(error) = self.spawn_command(&command, None) {
                    tracing::error!(%error, "startup command failed");
                }
            }
        }
    }

    pub fn project_windows(&mut self) {
        let camera = self.flacy.scene.camera;
        for window in self
            .space
            .elements()
            .filter(|w| w.is_mapped())
            .cloned()
            .collect::<Vec<_>>()
        {
            let Some(mut view) = window.view() else {
                continue;
            };
            let Some(node) = self.flacy.scene.windows.get(&view.id) else {
                continue;
            };
            let fullscreen = self.space.outputs().any(|o| {
                o.user_data()
                    .get::<FullscreenSurface>()
                    .and_then(|f| f.get())
                    .as_ref()
                    == Some(&window)
            });
            let was_fullscreen = view.fullscreen;
            view.fullscreen = fullscreen;
            if fullscreen {
                self.flacy.pointer_focus_dirty |= !was_fullscreen;
                view.zoom = 1.0;
                view.opacity = 1.0;
                continue;
            }
            let screen = camera.screen([node.x, node.y]);
            // Distant windows stay outside all outputs without overflowing protocol coordinates.
            let location: Point<i32, Logical> = (
                screen[0].clamp(-16_000_000.0, 16_000_000.0) as i32,
                screen[1].clamp(-16_000_000.0, 16_000_000.0) as i32,
            )
                .into();
            let changed = location != view.screen || view.zoom != camera.zoom || was_fullscreen;
            view.zoom = camera.zoom;
            view.opacity = self.flacy.config.visual.opacity;
            view.screen = location;
            drop(view);
            if changed {
                self.space.map_element(window, location, false);
                self.flacy.pointer_focus_dirty = true;
            }
        }
    }

    fn viewport_center(&self) -> [f64; 2] {
        self.space
            .output_under(self.pointer.current_location())
            .next()
            .or_else(|| self.space.outputs().next())
            .and_then(|o| self.space.output_geometry(o))
            .map_or([640.0, 360.0], |g| {
                [
                    f64::from(g.loc.x) + f64::from(g.size.w) / 2.0,
                    f64::from(g.loc.y) + f64::from(g.size.h) / 2.0,
                ]
            })
    }

    pub fn focus_window(&mut self, id: u64, center: bool) {
        let Some(window) = self.window_by_id(id) else {
            return;
        };
        if center {
            let viewport = self.viewport_center();
            let p = self.flacy.scene.windows[&id].center();
            self.flacy.scene.camera.x = p[0] - viewport[0] / self.flacy.scene.camera.zoom;
            self.flacy.scene.camera.y = p[1] - viewport[1] / self.flacy.scene.camera.zoom;
            self.project_windows();
        }
        self.space.raise_element(&window, true);
        self.flacy.pointer_focus_dirty = true;
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.set_focus(self, Some(window.into()), SERIAL_COUNTER.next_serial());
    }

    pub fn emit(&mut self, event: &str) {
        self.flacy.event = match event {
            "open" => 1.0,
            "close" => 2.0,
            "focus" => 3.0,
            "move" => 4.0,
            "zoom" => 5.0,
            "attach" => 6.0,
            "detach" => 7.0,
            "theme" => 8.0,
            "fullscreen" => 9.0,
            _ => 0.0,
        };
        self.flacy.event_started = Instant::now();
        self.flacy.revision += 1;
        if let Some(command) = self.flacy.config.hooks.get(event).cloned()
            && let Err(error) = self.spawn_command(&command, Some(event))
        {
            tracing::warn!(%error, "event hook failed");
        }
    }

    pub(crate) fn spawn_command(&mut self, line: &str, event: Option<&str>) -> Result<u32> {
        self.spawn_args(&shell_words::split(line)?, event)
    }

    fn spawn_args(&mut self, args: &[String], event: Option<&str>) -> Result<u32> {
        let program = args.first().context("spawn needs a program")?;
        let mut command = Command::new(program);
        command.args(&args[1..]).stdin(Stdio::null());
        command.env(
            "WAYLAND_DISPLAY",
            self.socket_name.as_deref().unwrap_or_default(),
        );
        command
            .env("XDG_CURRENT_DESKTOP", "flacy")
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_SESSION_DESKTOP", "flacy");
        command.env_remove("WAYLAND_SOCKET").env_remove("DISPLAY");
        #[cfg(feature = "xwayland")]
        if let Some(display) = self.xdisplay {
            command.env("DISPLAY", format!(":{display}"));
        }
        if let Some(socket) = &self.flacy.socket {
            command.env("FLACY_SOCKET", socket);
        }
        command.env_remove("FLACY_EVENT").env_remove("FLACY_WINDOW");
        if let Some(event) = event {
            command.env("FLACY_EVENT", event);
        }
        if let Some(id) = self.focused_id() {
            command.env("FLACY_WINDOW", id.to_string());
        }
        let child = command
            .spawn()
            .with_context(|| format!("start {program}"))?;
        let pid = child.id();
        self.flacy.children.push(child);
        Ok(pid)
    }

    pub fn command(&mut self, args: &[String]) -> Result<Value> {
        let command = args.first().context("command required")?.as_str();
        let arg = |n: usize| {
            args.get(n)
                .map(String::as_str)
                .ok_or_else(|| anyhow::anyhow!("missing argument {n} for {command}"))
        };
        let focused = || self.focused_id().context("no focused window");
        match command {
            "status" => {
                let wayland_socket = self.socket_name.as_ref().and_then(|name| {
                    std::env::var_os("XDG_RUNTIME_DIR").map(|runtime| PathBuf::from(runtime).join(name))
                });
                #[cfg(feature = "xwayland")]
                let display = self.xdisplay;
                #[cfg(not(feature = "xwayland"))]
                let display: Option<u32> = None;
                return Ok(json!({"wayland_display": self.socket_name, "wayland_socket": wayland_socket, "display": display, "ipc": self.flacy.socket, "camera": self.flacy.scene.camera, "focused": self.focused_id(), "shader_error": self.flacy.effects.borrow().error, "windows": self.flacy.scene.windows.len(), "isolated": SETTINGS.get().is_some_and(|s| s.isolated)}));
            }
            "windows" => return Ok(json!(self.space.elements().filter(|w| w.is_mapped()).filter_map(|w| Some(json!({"id": w.id()?, "title": window_title(w), "app_id": window_app_id(w), "geometry": self.flacy.scene.windows.get(&w.id()?)?, "group": self.flacy.scene.component(w.id()?)}))).collect::<Vec<_>>())),
            "scene" => return Ok(serde_json::to_value(&self.flacy.scene)?),
            "spawn" => { let pid = self.spawn_args(&args[1..], None)?; return Ok(json!({"pid": pid})); }
            "quit" => { self.running.store(false, Ordering::SeqCst); }
            "pan" => {
                let delta = if args.len() == 3 { [number(arg(1)?)?, number(arg(2)?)?] } else { let d = Side::parse(arg(1)?)?.delta(); [d[0] * self.flacy.config.desktop.pan_step, d[1] * self.flacy.config.desktop.pan_step] };
                let camera = &mut self.flacy.scene.camera;
                let x = camera.x + delta[0] / camera.zoom;
                let y = camera.y + delta[1] / camera.zoom;
                ensure!(x.is_finite() && y.is_finite(), "camera coordinate overflow");
                camera.x = x;
                camera.y = y;
                self.emit("move");
            }
            "zoom" => {
                let d = &self.flacy.config.desktop;
                let zoom = match arg(1)? { "in" => self.flacy.scene.camera.zoom * d.zoom_step, "out" => self.flacy.scene.camera.zoom / d.zoom_step, "reset" => d.default_zoom, value => number(value)? };
                ensure!(zoom > 0.0, "zoom must be positive");
                let pointer = self.pointer.current_location();
                self.flacy.scene.camera.zoom_at(zoom.clamp(d.min_zoom,d.max_zoom), [pointer.x,pointer.y]);
                self.emit("zoom");
            }
            "focus" => {
                let id = if let Ok(id) = arg(1)?.parse::<u64>() { ensure!(self.window_by_id(id).is_some(), "unknown window {id}"); id } else { self.flacy.scene.neighbor(focused()?, Side::parse(arg(1)?)?, false).context("no window in that direction")? };
                self.focus_window(id, true);
            }
            "center" => { self.focus_window(focused()?, true); }
            "move" => {
                let id = focused()?;
                let delta = [number(arg(1)?)?, number(arg(2)?)?];
                for member in self.flacy.scene.component(id) {
                    let window = &self.flacy.scene.windows[&member];
                    ensure!((window.x + delta[0]).is_finite() && (window.y + delta[1]).is_finite(), "window coordinate overflow");
                }
                self.flacy.scene.move_group(id, delta);
                self.emit("move");
            }
            "attach" => {
                let id = focused()?;
                let direction = Side::parse(arg(1)?)?;
                let target = if let Some(target) = args.get(2) { target.parse()? } else { self.flacy.scene.neighbor(id, direction, true).context("no neighboring group")? };
                self.flacy.scene.attach(id, target, direction.opposite(), self.flacy.config.desktop.gap)?;
                self.emit("attach");
            }
            "detach" => { let id = focused()?; self.flacy.scene.detach(id); self.emit("detach"); }
            "ribbon" => {
                let forward = match arg(1)? { "next" => true, "prev" => false, _ => bail!("ribbon expects next or prev") };
                let id = self.flacy.scene.ribbon(focused()?, forward).context("empty group")?;
                self.focus_window(id, true);
            }
            "bookmark" => {
                let name = arg(2)?.to_owned();
                match arg(1)? {
                    "save" => { self.flacy.scene.bookmarks.insert(name, self.flacy.scene.camera); }
                    "go" => {
                        let camera = if let Some(camera) = self.flacy.scene.bookmarks.get(&name) {
                            *camera
                        } else {
                            default_bookmark(&name, self.flacy.config.desktop.default_zoom)?
                        };
                        self.flacy.scene.bookmarks.entry(name).or_insert(camera);
                        self.flacy.scene.camera = Camera {
                            zoom: camera.zoom.clamp(self.flacy.config.desktop.min_zoom, self.flacy.config.desktop.max_zoom),
                            ..camera
                        };
                    }
                    _ => bail!("bookmark expects save or go"),
                }
            }
            "fullscreen" => { let window = self.window_by_id(focused()?).unwrap(); self.toggle_fullscreen(&window)?; self.emit("fullscreen"); }
            "close" => {
                let window = self.window_by_id(focused()?).unwrap();
                if let Some(surface) = window.0.toplevel() { surface.send_close(); }
                #[cfg(feature = "xwayland")]
                if let Some(surface) = window.0.x11_surface() { surface.close()?; }
            }
            "theme" => { self.flacy.config.visual = Visual::preset(arg(1)?)?; self.emit("theme"); self.redraw(); }
            "reload" => {
                let mut config = Config::load(SETTINGS.get().and_then(|s| s.config.as_deref()))?;
                if let Some(key) = SETTINGS.get().and_then(|s| s.mod_key.clone()) { config.input.modifier = key; }
                let bindings = config.bindings()?;
                // Reflow the entire candidate scene before changing any live state:
                // a finite gap can still overflow along a sufficiently long group.
                let mut scene = self.flacy.scene.clone();
                if config.desktop.gap != self.flacy.config.desktop.gap {
                    let mut pending = scene.windows.keys().copied().collect::<std::collections::BTreeSet<_>>();
                    while let Some(root) = pending.first().copied() {
                        let component = scene.component(root);
                        ensure!(scene.reflow(root, config.desktop.gap), "group layout coordinate overflow");
                        pending.retain(|id| !component.contains(id));
                    }
                }
                scene.camera.zoom = scene.camera.zoom.clamp(config.desktop.min_zoom, config.desktop.max_zoom);
                let keyboard = self.seat.get_keyboard().unwrap();
                self.restore_keyboard_keymap()?;
                let keymap_changed = config.input.layouts != self.flacy.config.input.layouts
                    || config.input.options != self.flacy.config.input.options;
                if keymap_changed {
                    keyboard.set_xkb_config(self, XkbConfig { layout: &config.input.layouts, options: Some(config.input.options.clone()), ..XkbConfig::default() })?;
                    self.reset_keyboard_keymap_tracking();
                }
                keyboard.change_repeat_info(config.input.repeat_rate, config.input.repeat_delay);
                self.flacy.bindings = bindings;
                self.flacy.config = config;
                self.flacy.scene = scene;
                self.flacy.effects.borrow_mut().generation += 1;
                self.emit("theme"); self.redraw();
            }
            "input" => { return self.inject_input(&args[1..]); }
            _ => bail!("unknown command {command}"),
        }
        self.project_windows();
        self.refresh_pointer_focus();
        Ok(json!({}))
    }

    fn redraw(&mut self) {
        for output in self.space.outputs().cloned().collect::<Vec<_>>() {
            self.backend_data.reset_buffers(&output);
        }
    }

    fn toggle_fullscreen(&mut self, window: &WindowElement) -> Result<()> {
        let fullscreen = self.space.outputs().any(|o| {
            o.user_data()
                .get::<FullscreenSurface>()
                .and_then(|f| f.get())
                .as_ref()
                == Some(window)
        });
        if let Some(surface) = window.0.toplevel() {
            if fullscreen {
                XdgShellHandler::unfullscreen_request(self, surface.clone());
            } else {
                XdgShellHandler::fullscreen_request(self, surface.clone(), None);
            }
        }
        #[cfg(feature = "xwayland")]
        if let Some(surface) = window.0.x11_surface() {
            use smithay::xwayland::XwmHandler;
            let xwm = surface.xwm_id().context("XWayland is disconnected")?;
            if fullscreen {
                XwmHandler::unfullscreen_request(self, xwm, surface.clone());
            } else {
                XwmHandler::fullscreen_request(self, xwm, surface.clone());
            }
        }
        Ok(())
    }

    pub fn desktop_pointer_motion(&mut self, pos: Point<f64, Logical>) {
        let corner = self
            .space
            .outputs()
            .filter_map(|o| self.space.output_geometry(o))
            .any(|g| {
                pos.x >= f64::from(g.loc.x)
                    && pos.y >= f64::from(g.loc.y)
                    && pos.x < f64::from(g.loc.x) + self.flacy.config.desktop.hot_corner_size
                    && pos.y < f64::from(g.loc.y) + self.flacy.config.desktop.hot_corner_size
            });
        if corner && !self.flacy.corner_active {
            self.flacy
                .scene
                .camera
                .zoom_at(self.flacy.config.desktop.default_zoom, [pos.x, pos.y]);
            self.project_windows();
            self.emit("zoom");
        }
        self.flacy.corner_active = corner;
        if let Some(drag) = self.flacy.drag.as_mut() {
            if drag.cancelled {
                self.flacy.last_pointer = pos;
                return;
            }
            let delta = pos - drag.pointer;
            drag.pointer = pos;
            drag.moved |= delta.x != 0.0 || delta.y != 0.0;
            let zoom = self.flacy.scene.camera.zoom;
            if let Some(id) = drag.window {
                self.flacy
                    .scene
                    .move_group(id, [delta.x / zoom, delta.y / zoom]);
            } else {
                self.flacy.scene.camera.x -= delta.x / zoom;
                self.flacy.scene.camera.y -= delta.y / zoom;
            }
            self.project_windows();
        } else if self.flacy.config.input.focus_follows_mouse && pos != self.flacy.last_pointer {
            self.update_keyboard_focus(pos, SERIAL_COUNTER.next_serial());
        }
        self.flacy.last_pointer = pos;
    }

    /// Finish a client-requested move. Called under a Smithay grab, so pointer focus
    /// is refreshed later by flacy_tick after the grab mutex has been released.
    pub(crate) fn finish_window_move(&mut self, window: &WindowElement) {
        let Some(view) = window.view() else { return };
        let id = view.id;
        let actual = self.space.element_location(window).unwrap_or(view.screen);
        let delta = (actual - view.screen).to_f64();
        let zoom = view.zoom;
        drop(view);
        if !self.flacy.scene.windows.contains_key(&id) {
            return;
        }
        self.flacy
            .scene
            .move_group(id, [delta.x / zoom, delta.y / zoom]);
        if self
            .flacy
            .scene
            .snap(
                id,
                self.flacy.config.desktop.gap,
                self.flacy.config.desktop.snap_distance / self.flacy.scene.camera.zoom,
            )
            .unwrap_or(false)
        {
            self.emit("attach");
        }
        self.project_windows();
        self.emit("move");
        self.flacy.pointer_focus_dirty = true;
    }

    pub fn desktop_pointer_button(&mut self, button: u32, pressed: bool) -> bool {
        if !pressed && self.flacy.drag.as_ref().is_some_and(|d| d.button == button) {
            let drag = self.flacy.drag.take().unwrap();
            if !drag.cancelled
                && drag.moved
                && let Some(id) = drag.window
                && self
                    .flacy
                    .scene
                    .snap(
                        id,
                        self.flacy.config.desktop.gap,
                        self.flacy.config.desktop.snap_distance / self.flacy.scene.camera.zoom,
                    )
                    .unwrap_or(false)
            {
                self.emit("attach");
            }
            if !drag.cancelled {
                self.project_windows();
                self.emit("move");
            }
            self.refresh_pointer_focus();
            return true;
        }
        let modifiers = self.seat.get_keyboard().unwrap().modifier_state();
        if pressed && self.desktop_modifier(modifiers) && (button == 0x110 || button == 0x112) {
            let pos = self.pointer.current_location();
            // Fullscreen has its own output-local render/input path. The ordinary
            // scene below it must never be selected by a desktop drag.
            if self.flacy.drag.is_some()
                || self.pointer.is_grabbed()
                || self.space.output_under(pos).any(|output| {
                    output
                        .user_data()
                        .get::<FullscreenSurface>()
                        .and_then(|f| f.get())
                        .is_some()
                })
            {
                return false;
            }
            let window = if button == 0x110 {
                self.space.element_under(pos).and_then(|(w, _)| w.id())
            } else {
                None
            };
            if let Some(id) = window {
                self.focus_window(id, false);
            }
            self.flacy.drag = Some(Drag {
                window,
                button,
                pointer: pos,
                moved: false,
                cancelled: false,
            });
            return true;
        }
        false
    }

    fn desktop_modifier(&self, modifiers: smithay::input::keyboard::ModifiersState) -> bool {
        self.flacy.config.input.modifier.split('+').all(|part| {
            match part.to_ascii_lowercase().as_str() {
                "super" | "mod" => modifiers.logo,
                "alt" => modifiers.alt,
                "ctrl" => modifiers.ctrl,
                "shift" => modifiers.shift,
                _ => false,
            }
        })
    }

    pub fn desktop_axis(&mut self, vertical: f64, horizontal: f64) -> bool {
        let modifiers = self.seat.get_keyboard().unwrap().modifier_state();
        if !self.desktop_modifier(modifiers) {
            return false;
        }
        if modifiers.shift {
            if vertical != 0.0 {
                let _ = self.command(&[
                    "ribbon".into(),
                    if vertical > 0.0 { "next" } else { "prev" }.into(),
                ]);
            }
        } else {
            let d = &self.flacy.config.desktop;
            let zoom = (self.flacy.scene.camera.zoom * (-vertical * d.zoom_step.ln() / 15.0).exp())
                .clamp(d.min_zoom, d.max_zoom);
            let pos = self.pointer.current_location();
            self.flacy.scene.camera.zoom_at(zoom, [pos.x, pos.y]);
            self.flacy.scene.camera.x += horizontal / zoom;
            self.emit("zoom");
            self.project_windows();
            self.refresh_pointer_focus();
        }
        true
    }

    /// Pace text on the event loop so clients can consume keymap/keyboard events
    /// between batches. The IPC response is sent only once delivery is complete.
    pub(crate) fn inject_text_async(
        &mut self,
        text: &str,
        reply: mpsc::SyncSender<Value>,
    ) -> Result<()> {
        ensure!(
            SETTINGS.get().is_some_and(|s| s.isolated),
            "start a dedicated instance with --isolated for macro input"
        );
        ensure!(
            !self.flacy.text_input_active,
            "text input is already in progress"
        );
        let keyboard = self.seat.get_keyboard().context("no keyboard")?;
        let focus = keyboard.current_focus().context("no focused window")?;
        let symbols = text
            .chars()
            .map(smithay::input::keyboard::Keysym::from_char)
            .collect::<Vec<_>>();
        let mut offset = 0;
        let started = Instant::now();
        self.handle
            .insert_source(Timer::immediate(), move |_, _, state| {
                let result = (|| -> Result<bool> {
                    ensure!(!state.flacy.text_input_cancelled, "text input cancelled");
                    ensure!(
                        started.elapsed() < Duration::from_secs(25),
                        "text input timed out"
                    );
                    ensure!(
                        focus.alive() && keyboard.current_focus().as_ref() == Some(&focus),
                        "keyboard focus changed during text input"
                    );
                    let end = (offset + 64).min(symbols.len());
                    keyboard.inject_text_keysyms(state, &symbols[offset..end], InputTime::now());
                    state.display_handle.flush_clients()?;
                    offset = end;
                    Ok(offset == symbols.len())
                })();
                match result {
                    Ok(false) => TimeoutAction::ToDuration(Duration::from_millis(8)),
                    result => {
                        state.flacy.text_input_active = false;
                        state.flacy.text_input_cancelled = false;
                        crate::ipc::reply(&reply, result.map(|_| json!({})));
                        TimeoutAction::Drop
                    }
                }
            })
            .map_err(|error| anyhow::anyhow!("schedule text input: {error}"))?;
        self.flacy.text_input_active = true;
        self.flacy.text_input_cancelled = false;
        Ok(())
    }

    fn inject_input(&mut self, args: &[String]) -> Result<Value> {
        ensure!(
            SETTINGS.get().is_some_and(|s| s.isolated),
            "start a dedicated instance with --isolated for macro input"
        );
        let arg = |n: usize| {
            args.get(n)
                .map(String::as_str)
                .context("missing input argument")
        };
        let serial = SERIAL_COUNTER.next_serial();
        let time = InputTime::now();
        match arg(0)? {
            "text" => {
                ensure!(
                    !self.flacy.text_input_active,
                    "text input is already in progress"
                );
                ensure!(args.len() == 2, "input text expects one text argument");
                let symbols = arg(1)?
                    .chars()
                    .map(smithay::input::keyboard::Keysym::from_char)
                    .collect::<Vec<_>>();
                let keyboard = self.seat.get_keyboard().unwrap();
                ensure!(
                    symbols.len() <= 64,
                    "long text must be sent through the IPC input text command"
                );
                keyboard.inject_text_keysyms(self, &symbols, time);
            }
            "key" => {
                self.restore_keyboard_keymap()?;
                let sym = xkbcommon::xkb::keysym_from_name(
                    arg(1)?,
                    xkbcommon::xkb::KEYSYM_CASE_INSENSITIVE,
                );
                let keyboard = self.seat.get_keyboard().unwrap();
                let state = match arg(2)? {
                    "down" => KeyState::Pressed,
                    "up" => KeyState::Released,
                    _ => bail!("key state must be down or up"),
                };
                // A layout switch or reload can change the keycode for the same
                // symbol while it is held. Its release must use the original code.
                let code = self.flacy.injected_keys.get(&sym).copied()
                    .or_else(|| keyboard.keycode_for_keysym(sym))
                    .context("keysym unavailable in current keymap")?;
                keyboard.input::<(), _>(self, code, state, serial, time, |_, _, _| {
                    FilterResult::Forward
                });
                match state {
                    KeyState::Pressed => { self.flacy.injected_keys.insert(sym, code); }
                    // Shifted names and aliases can resolve to the same keycode.
                    // Releasing that code also releases every remembered alias.
                    KeyState::Released => { self.flacy.injected_keys.retain(|_, held| *held != code); }
                }
            }
            "move" => {
                let pos = (number(arg(1)?)?, number(arg(2)?)?).into();
                self.absolute_pointer_motion(pos, time);
            }
            "relative" => {
                let delta = (number(arg(1)?)?, number(arg(2)?)?).into();
                self.relative_pointer_motion(delta, delta, time);
            }
            "button" => {
                let button = match arg(1)? {
                    "left" => 0x110,
                    "right" => 0x111,
                    "middle" => 0x112,
                    _ => bail!("unknown mouse button"),
                };
                let state = match arg(2)? {
                    "down" => ButtonState::Pressed,
                    "up" => ButtonState::Released,
                    _ => bail!("button state must be down or up"),
                };
                if state == ButtonState::Pressed {
                    self.update_keyboard_focus(self.pointer.current_location(), serial);
                }
                self.refresh_pointer_focus();
                self.dispatch_pointer_button(
                    &ButtonEvent {
                        button,
                        state,
                        serial,
                        time,
                    },
                );
                self.pointer.clone().frame(self);
            }
            "release" => {
                // The timer owns completion and clears the active flag. Keeping it
                // set until then prevents a new request from racing cancellation.
                self.flacy.text_input_cancelled = self.flacy.text_input_active;
                self.release_all_keys();
                self.flacy.injected_keys.clear();
                self.release_pointer_buttons(time);
            }
            _ => bail!("input expects text, key, move, relative, button or release"),
        }
        Ok(json!({}))
    }
}

fn default_bookmark(name: &str, zoom: f64) -> Result<Camera> {
    let index = name.parse::<f64>().unwrap_or(1.0);
    let x = index.mul_add(2400.0, -2400.0);
    ensure!(x.is_finite(), "bookmark coordinate must be finite");
    Ok(Camera { x, y: 0.0, zoom })
}

fn number(value: &str) -> Result<f64> {
    let value: f64 = value.parse()?;
    ensure!(value.is_finite(), "number must be finite");
    Ok(value)
}

pub fn window_title(window: &WindowElement) -> String {
    if let Some(surface) = window.0.toplevel() {
        return toplevel_property(surface, false);
    }
    #[cfg(feature = "xwayland")]
    if let Some(surface) = window.0.x11_surface() {
        return surface.title();
    }
    String::new()
}
pub fn window_app_id(window: &WindowElement) -> String {
    if let Some(surface) = window.0.toplevel() {
        return toplevel_property(surface, true);
    }
    #[cfg(feature = "xwayland")]
    if let Some(surface) = window.0.x11_surface() {
        return surface.class();
    }
    String::new()
}
fn toplevel_property(surface: &ToplevelSurface, app_id: bool) -> String {
    with_states(surface.wl_surface(), |states| {
        let data = states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .unwrap()
            .lock()
            .unwrap();
        if app_id {
            data.app_id.clone().unwrap_or_default()
        } else {
            data.title.clone().unwrap_or_default()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::default_bookmark;

    #[test]
    fn default_bookmarks_reject_nonfinite_coordinates() {
        for name in ["NaN", "inf", "-inf", "1e308"] {
            assert!(default_bookmark(name, 1.0).is_err(), "accepted {name}");
        }
        assert_eq!(default_bookmark("2", 0.75).unwrap().x, 2400.0);
        assert_eq!(default_bookmark("work", 0.75).unwrap().zoom, 0.75);
    }
}
