use std::cell::RefCell;

#[cfg(feature = "xwayland")]
use smithay::xwayland::XWaylandClientData;

#[cfg(feature = "udev")]
use smithay::wayland::drm_syncobj::DrmSyncobjCachedState;

use smithay::{
    backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state},
    desktop::{
        LayerSurface, PopupKind, PopupManager, Space, WindowSurfaceType, layer_map_for_output,
    },
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::{
        calloop::Interest,
        wayland_server::{
            Client, Resource,
            protocol::{wl_buffer::WlBuffer, wl_output, wl_surface::WlSurface},
        },
    },
    utils::{IsAlive, Logical, Point, Rectangle, SERIAL_COUNTER, Size},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
            SurfaceAttributes, TraversalAction, add_blocker, add_pre_commit_hook, get_parent,
            is_sync_subsurface, with_states, with_surface_tree_upward,
        },
        dmabuf::get_dmabuf,
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
                WlrLayerShellHandler, WlrLayerShellState,
            },
            xdg::XdgToplevelSurfaceData,
        },
    },
};

use crate::{
    ClientState,
    focus::KeyboardFocusTarget,
    state::{AnvilState, Backend},
};

mod element;
mod grabs;
pub(crate) mod ssd;
#[cfg(feature = "xwayland")]
mod x11;
mod xdg;

pub use self::element::*;
pub use self::grabs::*;

fn fullscreen_output(
    window: &WindowElement,
    requested: Option<Output>,
    space: &Space<WindowElement>,
) -> Option<(Output, Rectangle<i32, Logical>)> {
    let output = requested
        .filter(|output| space.outputs().any(|mapped| mapped == output))
        .or_else(|| space.outputs_for_element(window).first().cloned())
        // A new window may request fullscreen before its first buffer is mapped.
        .or_else(|| space.outputs().next().cloned())?;
    let geometry = space.output_geometry(&output)?;
    Some((output, geometry))
}

/// Convert an output work area into client coordinates. Decorations are part of
/// the outer window, but xdg/X11 configure sizes describe only the client area.
fn maximized_size(work_area: Size<i32, Logical>, zoom: f64, decorated: bool) -> Size<i32, Logical> {
    let header = if decorated { ssd::HEADER_BAR_HEIGHT } else { 0 };
    (
        ((f64::from(work_area.w) / zoom).floor() as i32).max(1),
        ((f64::from(work_area.h) / zoom).floor() as i32)
            .saturating_sub(header)
            .max(1),
    )
        .into()
}

#[derive(Default)]
pub struct FullscreenSurface(RefCell<Option<WindowElement>>);

impl FullscreenSurface {
    pub fn set(&self, window: WindowElement) {
        *self.0.borrow_mut() = Some(window);
    }

    pub fn get(&self) -> Option<WindowElement> {
        let mut window = self.0.borrow_mut();
        if window.as_ref().map(|w| !w.alive()).unwrap_or(false) {
            *window = None;
        }
        window.clone()
    }

    pub fn clear(&self) -> Option<WindowElement> {
        self.0.borrow_mut().take()
    }
}

impl<BackendData: Backend> BufferHandler for AnvilState<BackendData> {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl<BackendData: Backend> CompositorHandler for AnvilState<BackendData> {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        #[cfg(feature = "xwayland")]
        if let Some(state) = client.get_data::<XWaylandClientData>() {
            return &state.compositor_state;
        }
        if let Some(state) = client.get_data::<ClientState>() {
            return &state.compositor_state;
        }
        panic!("Unknown client data type")
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, move |state, _dh, surface| {
            #[cfg(feature = "udev")]
            let mut acquire_point = None;
            let maybe_dmabuf = with_states(surface, |surface_data| {
                #[cfg(feature = "udev")]
                acquire_point.clone_from(
                    &surface_data
                        .cached_state
                        .get::<DrmSyncobjCachedState>()
                        .pending()
                        .acquire_point,
                );
                surface_data
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer
                    .as_ref()
                    .and_then(|assignment| match assignment {
                        BufferAssignment::NewBuffer(buffer) => get_dmabuf(buffer).cloned().ok(),
                        _ => None,
                    })
            });
            if let Some(dmabuf) = maybe_dmabuf {
                #[cfg(feature = "udev")]
                if let Some(acquire_point) = acquire_point
                    && let Ok((blocker, source)) = acquire_point.generate_blocker()
                {
                    let client = surface.client().unwrap();
                    let res = state.handle.insert_source(source, move |_, _, data| {
                        let dh = data.display_handle.clone();
                        data.client_compositor_state(&client)
                            .blocker_cleared(data, &dh);
                        Ok(())
                    });
                    if res.is_ok() {
                        add_blocker(surface, blocker);
                        return;
                    }
                }
                if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ)
                    && let Some(client) = surface.client()
                {
                    let res = state.handle.insert_source(source, move |_, _, data| {
                        let dh = data.display_handle.clone();
                        data.client_compositor_state(&client)
                            .blocker_cleared(data, &dh);
                        Ok(())
                    });
                    if res.is_ok() {
                        add_blocker(surface, blocker);
                    }
                }
            }
        });
    }

    fn commit(&mut self, surface: &WlSurface) {
        let was_mapped =
            with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false);
        on_commit_buffer_handler::<Self>(surface);
        let unmapped = was_mapped
            && !with_renderer_surface_state(surface, |state| state.buffer().is_some())
                .unwrap_or(false);
        self.backend_data.early_import(surface);

        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(window) = self.window_for_surface(&root) {
                window.0.on_commit();

                if &root == surface {
                    if unmapped && window.is_wayland() {
                        // A null-buffer commit unmaps an xdg toplevel without
                        // destroying it. Smithay has already reset its role state.
                        window.restore_fullscreen();
                        for output in self.space.outputs().cloned().collect::<Vec<_>>() {
                            if let Some(fullscreen) = output.user_data().get::<FullscreenSurface>()
                                && fullscreen.get().as_ref() == Some(&window)
                            {
                                fullscreen.clear();
                                self.backend_data.reset_buffers(&output);
                            }
                        }
                        with_states(surface, |states| {
                            if let Some(data) = states.data_map.get::<RefCell<SurfaceData>>() {
                                data.borrow_mut().resize_state = ResizeState::NotResizing;
                            }
                        });
                        self.flacy.pointer_focus_dirty = true;
                    }
                    let buffer_offset = with_states(surface, |states| {
                        states
                            .cached_state
                            .get::<SurfaceAttributes>()
                            .current()
                            .buffer_delta
                            .take()
                    });

                    if let Some(buffer_offset) = buffer_offset {
                        let current_loc = self.space.element_location(&window).unwrap();
                        self.space
                            .map_element(window, current_loc + buffer_offset, false);
                    }
                    // The bounding box must reflect the new buffer before anchoring
                    // a resize, including the final commit after the grab ended.
                    xdg::handle_toplevel_commit(&mut self.space, surface);
                }
            }
        }
        self.popups.commit(surface);

        if matches!(&self.cursor_status, CursorImageStatus::Surface(cursor_surface) if cursor_surface == surface)
        {
            with_states(surface, |states| {
                let cursor_image_attributes = states.data_map.get::<CursorImageSurfaceData>();

                if let Some(mut cursor_image_attributes) =
                    cursor_image_attributes.map(|attrs| attrs.lock().unwrap())
                {
                    let buffer_delta = states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .current()
                        .buffer_delta
                        .take();
                    if let Some(buffer_delta) = buffer_delta {
                        tracing::trace!(hotspot = ?cursor_image_attributes.hotspot, ?buffer_delta, "decrementing cursor hotspot");
                        cursor_image_attributes.hotspot -= buffer_delta;
                    }
                }
            });
        }

        if matches!(&self.dnd_icon, Some(icon) if &icon.surface == surface) {
            let dnd_icon = self.dnd_icon.as_mut().unwrap();
            with_states(&dnd_icon.surface, |states| {
                let buffer_delta = states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer_delta
                    .take()
                    .unwrap_or_default();
                tracing::trace!(offset = ?dnd_icon.offset, ?buffer_delta, "moving dnd offset");
                dnd_icon.offset += buffer_delta;
            });
        }

        ensure_initial_configure(surface, &self.space, &mut self.popups);
        if unmapped {
            self.restore_focus_after_layer_unmap(surface);
        }
    }
}

impl<BackendData: Backend> WlrLayerShellHandler for AnvilState<BackendData> {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        wl_output: Option<wl_output::WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = wl_output
            .as_ref()
            .and_then(Output::from_resource)
            .filter(|output| self.space.outputs().any(|mapped| mapped == output))
            .or_else(|| self.space.outputs().next().cloned());
        let Some(output) = output else {
            // The last monitor may have been unplugged while the client was starting.
            surface.send_close();
            return;
        };
        let layer = LayerSurface::new(surface, namespace);
        if let Err(error) = layer_map_for_output(&output).map_layer(&layer) {
            tracing::warn!(?error, "Failed to map layer surface");
            layer.layer_surface().send_close();
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        if let Some((mut map, layer)) = self.space.outputs().find_map(|o| {
            let map = layer_map_for_output(o);
            let layer = map
                .layers()
                .find(|&layer| layer.layer_surface() == &surface)
                .cloned();
            layer.map(|layer| (map, layer))
        }) {
            map.unmap_layer(&layer);
        }
        self.restore_focus_after_layer_unmap(surface.wl_surface());
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    fn restore_focus_after_layer_unmap(&mut self, surface: &WlSurface) {
        self.flacy.pointer_focus_dirty = true;
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        if !matches!(keyboard.current_focus(), Some(KeyboardFocusTarget::LayerSurface(layer)) if layer.wl_surface() == surface)
        {
            return;
        }

        // A dismissed launcher may reveal another exclusive layer. Otherwise,
        // the last focused window is normally the topmost mapped Space element.
        let target = self
            .layer_shell_state
            .layer_surfaces()
            .rev()
            .find_map(|candidate| {
                let exclusive = candidate.wl_surface() != surface
                    && candidate.alive()
                    && with_renderer_surface_state(candidate.wl_surface(), |state| {
                        state.buffer().is_some()
                    })
                    .unwrap_or(false)
                    && candidate.with_cached_state(|state| {
                        state.keyboard_interactivity == KeyboardInteractivity::Exclusive
                            && matches!(state.layer, Layer::Top | Layer::Overlay)
                    });
                exclusive
                    .then(|| {
                        self.space.outputs().find_map(|output| {
                            layer_map_for_output(output)
                                .layers()
                                .find(|layer| layer.layer_surface() == &candidate)
                                .cloned()
                        })
                    })
                    .flatten()
            })
            .map(KeyboardFocusTarget::from)
            .or_else(|| {
                self.space
                    .elements()
                    .rev()
                    .find(|window| window.alive() && window.is_mapped())
                    .cloned()
                    .map(KeyboardFocusTarget::from)
            });
        keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
    }

    /// Restore clients before an output leaves the desktop. Keeping fullscreen
    /// state without its output would turn a game into an oversized canvas window.
    #[cfg(feature = "udev")]
    pub(crate) fn close_output_surfaces(&mut self, output: &Output) {
        let fullscreen = output
            .user_data()
            .get::<FullscreenSurface>()
            .and_then(|fullscreen| fullscreen.get());
        if let Some(window) = fullscreen {
            if let Some(surface) = window.0.toplevel() {
                smithay::wayland::shell::xdg::XdgShellHandler::unfullscreen_request(
                    self,
                    surface.clone(),
                );
            }
            #[cfg(feature = "xwayland")]
            if let Some(surface) = window.0.x11_surface()
                && let Some(xwm) = surface.xwm_id()
            {
                smithay::xwayland::XwmHandler::unfullscreen_request(self, xwm, surface.clone());
            }
        }
        let removed_layers = {
            let mut layers = layer_map_for_output(output);
            let removed = layers.layers().cloned().collect::<Vec<_>>();
            for layer in &removed {
                layer.layer_surface().send_close();
                layers.unmap_layer(layer);
            }
            removed
        };
        for layer in removed_layers {
            self.restore_focus_after_layer_unmap(layer.wl_surface());
        }
        self.flacy.pointer_focus_dirty = true;
    }

    fn prepare_fullscreen(&mut self, window: &WindowElement, output: &Output) {
        // One fullscreen window per output. Restore a displaced window's
        // configure/decorations and remove the moving window from its old output.
        let previous = output
            .user_data()
            .get::<FullscreenSurface>()
            .and_then(|f| f.get());
        if let Some(previous) = previous.filter(|previous| previous != window) {
            if let Some(surface) = previous.0.toplevel() {
                smithay::wayland::shell::xdg::XdgShellHandler::unfullscreen_request(
                    self,
                    surface.clone(),
                );
            }
            #[cfg(feature = "xwayland")]
            if let Some(surface) = previous.0.x11_surface()
                && let Some(xwm) = surface.xwm_id()
            {
                smithay::xwayland::XwmHandler::unfullscreen_request(self, xwm, surface.clone());
            }
        }
        for old_output in self.space.outputs().cloned().collect::<Vec<_>>() {
            if &old_output != output
                && let Some(fullscreen) = old_output.user_data().get::<FullscreenSurface>()
                && fullscreen.get().as_ref() == Some(window)
            {
                fullscreen.clear();
                self.backend_data.reset_buffers(&old_output);
            }
        }
        window.save_fullscreen();
        output
            .user_data()
            .insert_if_missing(FullscreenSurface::default);
        output
            .user_data()
            .get::<FullscreenSurface>()
            .unwrap()
            .set(window.clone());
        self.backend_data.reset_buffers(output);
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<WindowElement> {
        self.space
            .elements()
            .find(|window| window.wl_surface().map(|s| &*s == surface).unwrap_or(false))
            .cloned()
    }
}

#[derive(Default)]
pub struct SurfaceData {
    pub geometry: Option<Rectangle<i32, Logical>>,
    pub resize_state: ResizeState,
}

fn ensure_initial_configure(
    surface: &WlSurface,
    space: &Space<WindowElement>,
    popups: &mut PopupManager,
) {
    with_surface_tree_upward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            states
                .data_map
                .insert_if_missing(|| RefCell::new(SurfaceData::default()));
        },
        |_, _, _| true,
    );

    if let Some(window) = space
        .elements()
        .find(|window| window.wl_surface().map(|s| &*s == surface).unwrap_or(false))
        .cloned()
    {
        // send the initial configure if relevant
        #[cfg_attr(not(feature = "xwayland"), allow(irrefutable_let_patterns))]
        if let Some(toplevel) = window.0.toplevel() {
            let initial_configure_sent = with_states(surface, |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .initial_configure_sent
            });
            if !initial_configure_sent {
                toplevel.send_configure();
            }
        }

        return;
    }

    if let Some(popup) = popups.find_popup(surface) {
        let popup = match popup {
            PopupKind::Xdg(ref popup) => popup,
            // Doesn't require configure
            PopupKind::InputMethod(ref _input_popup) => {
                return;
            }
        };

        if !popup.is_initial_configure_sent() {
            // NOTE: This should never fail as the initial configure is always
            // allowed.
            popup.send_configure().expect("initial configure failed");
        }

        return;
    };

    if let Some(output) = space.outputs().find(|o| {
        let map = layer_map_for_output(o);
        map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .is_some()
    }) {
        let initial_configure_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .unwrap()
                .lock()
                .unwrap()
                .initial_configure_sent
        });

        let mut map = layer_map_for_output(output);

        // arrange the layers before sending the initial configure
        // to respect any size the client may have sent
        map.arrange();
        // send the initial configure if relevant
        if !initial_configure_sent {
            let layer = map
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .unwrap();

            layer.layer_surface().send_configure();
        }
    };
}

fn place_new_window(
    space: &mut Space<WindowElement>,
    pointer_location: Point<f64, Logical>,
    window: &WindowElement,
    activate: bool,
) {
    // place the window at a random location on same output as pointer
    // or if there is not output in a [0;800]x[0;800] square
    use rand::distributions::{Distribution, Uniform};

    let output = space
        .output_under(pointer_location)
        .next()
        .or_else(|| space.outputs().next())
        .cloned();
    let output_geometry = output
        .and_then(|o| {
            let geo = space.output_geometry(&o)?;
            let map = layer_map_for_output(&o);
            let zone = map.non_exclusive_zone();
            Some(Rectangle::new(geo.loc + zone.loc, zone.size))
        })
        .unwrap_or_else(|| Rectangle::from_size((800, 800).into()));

    // set the initial toplevel bounds
    #[allow(irrefutable_let_patterns)]
    if let Some(toplevel) = window.0.toplevel() {
        toplevel.with_pending_state(|state| {
            state.bounds = Some(output_geometry.size);
        });
    }

    let max_x = placement_end(output_geometry.loc.x, output_geometry.size.w);
    let max_y = placement_end(output_geometry.loc.y, output_geometry.size.h);
    // Exclusive layers can consume the entire work area. Inclusive ranges also
    // support a one-pixel or empty area without panicking in Uniform::new.
    let x_range = Uniform::new_inclusive(output_geometry.loc.x, max_x);
    let y_range = Uniform::new_inclusive(output_geometry.loc.y, max_y);
    let mut rng = rand::thread_rng();
    let x = x_range.sample(&mut rng);
    let y = y_range.sample(&mut rng);

    space.map_element(window.clone(), (x, y), activate);
}

pub fn fixup_positions(space: &mut Space<WindowElement>, _pointer_location: Point<f64, Logical>) {
    for output in space.outputs() {
        layer_map_for_output(output).arrange();
        let Some(geometry) = space.output_geometry(output) else {
            continue;
        };
        if let Some(window) = output
            .user_data()
            .get::<FullscreenSurface>()
            .and_then(FullscreenSurface::get)
        {
            if let Some(toplevel) = window.0.toplevel() {
                toplevel.with_pending_state(|state| state.size = Some(geometry.size));
                toplevel.send_pending_configure();
            }
            #[cfg(feature = "xwayland")]
            if let Some(surface) = window.0.x11_surface()
                && surface.last_configure() != geometry
                && let Err(error) = surface.configure(geometry)
            {
                tracing::warn!(?error, "Failed to resize fullscreen X11 window");
            }
        }
    }

    // A maximized window still belongs to the canvas. Refit its client area
    // when the output geometry changes, preserving the saved unmaximized size.
    for window in space.elements().cloned().collect::<Vec<_>>() {
        let maximized = if let Some(toplevel) = window.0.toplevel() {
            toplevel.with_pending_state(|state| {
                use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
                state.states.contains(State::Maximized) && !state.states.contains(State::Fullscreen)
            })
        } else {
            #[cfg(feature = "xwayland")]
            {
                window
                    .0
                    .x11_surface()
                    .is_some_and(|surface| surface.is_maximized() && !surface.is_fullscreen())
            }
            #[cfg(not(feature = "xwayland"))]
            {
                false
            }
        };
        if !maximized {
            continue;
        }
        let Some((output, geometry)) = fullscreen_output(&window, None, space) else {
            continue;
        };
        let zone = layer_map_for_output(&output).non_exclusive_zone();
        let size = maximized_size(zone.size, window.zoom(), window.decoration_state().is_ssd);
        let location = geometry.loc + zone.loc;
        if let Some(toplevel) = window.0.toplevel() {
            toplevel.with_pending_state(|state| state.size = Some(size));
            toplevel.send_pending_configure();
        }
        #[cfg(feature = "xwayland")]
        if let Some(surface) = window.0.x11_surface() {
            let geometry = Rectangle::new(location, size);
            if surface.last_configure() != geometry
                && let Err(error) = surface.configure(geometry)
            {
                tracing::warn!(?error, "Failed to resize maximized X11 window");
            }
        }
        space.map_element(window, location, false);
    }
}

fn placement_end(start: i32, extent: i32) -> i32 {
    start.saturating_add((i64::from(extent.max(0)) * 2 / 3) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximized_client_and_header_fit_the_work_area_at_any_zoom() {
        let area: Size<i32, Logical> = (1280, 720).into();
        for zoom in [0.5, 1.0, 1.25, 2.0, 8.0] {
            for decorated in [false, true] {
                let size = maximized_size(area, zoom, decorated);
                let header = if decorated { ssd::HEADER_BAR_HEIGHT } else { 0 };
                let width = f64::from(size.w) * zoom;
                let height = f64::from(size.h + header) * zoom;
                assert!(width <= 1280.0 && 1280.0 - width < zoom);
                assert!(height <= 720.0 && 720.0 - height < zoom);
            }
        }
        assert_eq!(maximized_size((0, 0).into(), 2.0, true), (1, 1).into());
    }

    #[test]
    fn placement_handles_empty_tiny_and_extreme_work_areas() {
        for extent in [i32::MIN, -1, 0, 1] {
            assert_eq!(placement_end(100, extent), 100);
        }
        assert_eq!(placement_end(-200, 300), 0);
        assert_eq!(placement_end(i32::MAX - 1, i32::MAX), i32::MAX);
    }
}
