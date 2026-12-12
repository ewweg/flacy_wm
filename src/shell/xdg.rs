use std::cell::RefCell;

use smithay::{
    desktop::{
        PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Space, Window,
        WindowSurfaceType, find_popup_root_surface, get_popup_toplevel_coords,
        layer_map_for_output,
    },
    input::{Seat, pointer::Focus},
    output::Output,
    reexports::{
        wayland_protocols::xdg::{decoration as xdg_decoration, shell::server::xdg_toplevel},
        wayland_server::{
            Resource,
            protocol::{wl_output, wl_seat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, Rectangle, Serial},
    wayland::{
        compositor::with_states,
        seat::WaylandFocus,
        shell::xdg::{
            Configure, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler,
            XdgShellState,
        },
    },
};
use tracing::{trace, warn};

use crate::{
    focus::KeyboardFocusTarget,
    shell::{TouchMoveSurfaceGrab, TouchResizeSurfaceGrab},
    state::{AnvilState, Backend},
};

use super::{
    FullscreenSurface, PointerMoveSurfaceGrab, PointerResizeSurfaceGrab, ResizeData, ResizeState,
    SurfaceData, WindowElement, fullscreen_output, maximized_size, place_new_window,
};

#[derive(Default)]
struct XdgFullscreenState(RefCell<Option<bool>>);

impl<BackendData: Backend> XdgShellHandler for AnvilState<BackendData> {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // Do not send a configure here, the initial configure
        // of a xdg_surface has to be sent during the commit if
        // the surface is not already configured
        let window = WindowElement(Window::new_wayland_window(surface.clone()));
        place_new_window(
            &mut self.space,
            self.pointer.current_location(),
            &window,
            true,
        );
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        // Do not send a configure here, the initial configure
        // of a xdg_surface has to be sent during the commit if
        // the surface is not already configured

        self.unconstrain_popup(&surface);

        if let Err(err) = self.popups.track_popup(PopupKind::from(surface)) {
            warn!("Failed to track popup: {}", err);
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let seat: Seat<AnvilState<BackendData>> = Seat::from_resource(&seat).unwrap();
        self.move_request_xdg(&surface, &seat, serial)
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        // Reusing the press serial must not replace an active resize. Installing
        // a replacement would run the old grab's cleanup after overwriting its
        // resize state, finalizing the new operation before it starts.
        let resizing = with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<RefCell<SurfaceData>>()
                .is_some_and(|data| matches!(data.borrow().resize_state, ResizeState::Resizing(_)))
        });
        if resizing {
            return;
        }
        let seat: Seat<AnvilState<BackendData>> = Seat::from_resource(&seat).unwrap();

        if let Some(touch) = seat.get_touch()
            && touch.has_grab(serial)
        {
            let start_data = touch.grab_start_data().unwrap();
            tracing::info!(?start_data);

            // If the client disconnects after requesting a move
            // we can just ignore the request
            let Some(window) = self.window_for_surface(surface.wl_surface()) else {
                tracing::info!("no window");
                return;
            };

            // If the focus was for a different surface, ignore the request.
            if start_data.focus.is_none()
                || !start_data
                    .focus
                    .as_ref()
                    .unwrap()
                    .0
                    .same_client_as(&surface.wl_surface().id())
            {
                tracing::info!("different surface");
                return;
            }
            let geometry = window.0.geometry();
            let loc = self.space.element_location(&window).unwrap();
            let (initial_window_location, initial_window_size) = (loc, geometry.size);

            with_states(surface.wl_surface(), move |states| {
                states
                    .data_map
                    .get::<RefCell<SurfaceData>>()
                    .unwrap()
                    .borrow_mut()
                    .resize_state = ResizeState::Resizing(ResizeData {
                    edges: edges.into(),
                    initial_window_location,
                    initial_window_size,
                });
            });

            let grab = TouchResizeSurfaceGrab {
                start_data,
                window,
                edges: edges.into(),
                initial_window_location,
                initial_window_size,
                last_window_size: initial_window_size,
            };

            touch.set_grab(self, grab, serial);
            return;
        }

        let pointer = seat.get_pointer().unwrap();

        // Check that this surface has a click grab.
        if !pointer.has_grab(serial) {
            return;
        }

        let start_data = pointer.grab_start_data().unwrap();

        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };

        // If the focus was for a different surface, ignore the request.
        if start_data.focus.is_none()
            || !start_data
                .focus
                .as_ref()
                .unwrap()
                .0
                .same_client_as(&surface.wl_surface().id())
        {
            return;
        }

        let geometry = window.0.geometry();
        let loc = self.space.element_location(&window).unwrap();
        let (initial_window_location, initial_window_size) = (loc, geometry.size);

        with_states(surface.wl_surface(), move |states| {
            states
                .data_map
                .get::<RefCell<SurfaceData>>()
                .unwrap()
                .borrow_mut()
                .resize_state = ResizeState::Resizing(ResizeData {
                edges: edges.into(),
                initial_window_location,
                initial_window_size,
            });
        });

        let grab = PointerResizeSurfaceGrab {
            start_data,
            window,
            edges: edges.into(),
            initial_window_location,
            initial_window_size,
            last_window_size: initial_window_size,
        };

        pointer.set_grab(self, grab, serial, Focus::Clear);
    }

    fn ack_configure(&mut self, surface: WlSurface, configure: Configure) {
        if let Configure::Toplevel(configure) = configure {
            with_states(&surface, |states| {
                if let Some(data) = states.data_map.get::<RefCell<SurfaceData>>() {
                    let mut data = data.borrow_mut();
                    if let ResizeState::WaitingForFinalAck(resize_data, serial) = data.resize_state
                        && configure.serial >= serial
                        && !configure
                            .state
                            .states
                            .contains(xdg_toplevel::State::Resizing)
                    {
                        data.resize_state = ResizeState::WaitingForCommit(resize_data);
                    }
                }
            });

            let window = self
                .space
                .elements()
                .find(|element| element.wl_surface().as_deref() == Some(&surface));
            if let Some(window) = window {
                use xdg_decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
                let is_ssd = configure
                    .state
                    .decoration_mode
                    .map(|mode| mode == Mode::ServerSide)
                    .unwrap_or(false);
                window.set_ssd(
                    is_ssd
                        && !configure
                            .state
                            .states
                            .contains(xdg_toplevel::State::Fullscreen),
                );
            }
        }
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        wl_output: Option<wl_output::WlOutput>,
    ) {
        let window = self.window_for_surface(surface.wl_surface());
        let selected = window.as_ref().and_then(|window| {
            fullscreen_output(
                window,
                wl_output.as_ref().and_then(Output::from_resource),
                &self.space,
            )
        });
        if let (Some(window), Some((output, geometry))) = (window, selected) {
            window
                .user_data()
                .insert_if_missing(XdgFullscreenState::default);
            let was_maximized = surface.with_pending_state(|state| {
                state.states.contains(xdg_toplevel::State::Maximized)
            });
            let already_fullscreen = self.space.outputs().any(|output| {
                output
                    .user_data()
                    .get::<FullscreenSurface>()
                    .and_then(|fullscreen| fullscreen.get())
                    .as_ref()
                    == Some(&window)
            });
            if !already_fullscreen {
                *window
                    .user_data()
                    .get::<XdgFullscreenState>()
                    .unwrap()
                    .0
                    .borrow_mut() = Some(was_maximized);
            }
            let client_output = self
                .display_handle
                .get_client(surface.wl_surface().id())
                .ok()
                .and_then(|client| output.client_outputs(&client).next());
            self.prepare_fullscreen(&window, &output);
            surface.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Fullscreen);
                state.size = Some(geometry.size);
                state.fullscreen_output = client_output;
            });
            trace!("Fullscreening: {:?}", window);
        }

        // A request always receives a configure, even when no output is available.
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        let window = self.window_for_surface(surface.wl_surface());
        let output = window.as_ref().and_then(|window| {
            self.space
                .outputs()
                .find(|output| {
                    output
                        .user_data()
                        .get::<FullscreenSurface>()
                        .and_then(|fullscreen| fullscreen.get())
                        .as_ref()
                        == Some(window)
                })
                .cloned()
        });
        let restore = window.as_ref().and_then(WindowElement::restore_fullscreen);
        let was_maximized = window.as_ref().and_then(|window| {
            window
                .user_data()
                .get::<XdgFullscreenState>()
                .and_then(|state| state.0.borrow_mut().take())
        });
        let maximized = surface.with_pending_state(|state| {
            state.states.contains(xdg_toplevel::State::Maximized)
        });
        let maximized_placement = window.as_ref().and_then(|window| {
            if !maximized {
                return None;
            }
            let (output, geometry) = fullscreen_output(window, output, &self.space)?;
            let zone = layer_map_for_output(&output).non_exclusive_zone();
            Some((
                geometry.loc + zone.loc,
                maximized_size(
                    zone.size,
                    self.flacy.scene.camera.zoom,
                    window.decoration_state().is_ssd,
                ),
            ))
        });
        surface.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Fullscreen);
            // An unset_maximized request during fullscreen asks the client to
            // choose its floating size, rather than restore a maximized size.
            let floating_size = if was_maximized == Some(true) {
                None
            } else {
                restore.map(|saved| saved.size)
            };
            state.size = maximized_placement.map(|(_, size)| size).or(floating_size);
            state.fullscreen_output = None;
        });
        for output in self.space.outputs().cloned().collect::<Vec<_>>() {
            if let Some(fullscreen) = output.user_data().get::<FullscreenSurface>()
                && fullscreen.get().as_ref() == window.as_ref()
            {
                fullscreen.clear();
                self.backend_data.reset_buffers(&output);
            }
        }
        // Leave the fullscreen projection before applying maximized placement.
        // Otherwise the next tick restores the old canvas location over it.
        self.project_windows();
        if let (Some(window), Some((location, _))) = (window, maximized_placement) {
            self.space.map_element(window, location, true);
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        let fullscreen = surface.with_pending_state(|state| {
            let fullscreen = state.states.contains(xdg_toplevel::State::Fullscreen);
            if fullscreen {
                state.states.set(xdg_toplevel::State::Maximized);
            }
            fullscreen
        });
        if !fullscreen
            && let Some(window) = self.window_for_surface(surface.wl_surface())
            && let Some((output, geometry)) = fullscreen_output(&window, None, &self.space)
        {
            let zone = layer_map_for_output(&output).non_exclusive_zone();
            let size = maximized_size(zone.size, window.zoom(), window.decoration_state().is_ssd);
            surface.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Maximized);
                state.size = Some(size);
            });
            self.space
                .map_element(window, geometry.loc + zone.loc, true);
        }

        // The protocol demands us to always reply with a configure,
        // regardless of we fulfilled the request or not
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        } else {
            // Will be sent during initial configure
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Maximized);
            if !state.states.contains(xdg_toplevel::State::Fullscreen) {
                state.size = None;
            }
        });

        // The protocol demands us to always reply with a configure,
        // regardless of we fulfilled the request or not
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        } else {
            // Will be sent during initial configure
        }
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let seat: Seat<AnvilState<BackendData>> = Seat::from_resource(&seat).unwrap();
        let kind = PopupKind::Xdg(surface);
        if let Some(root) = find_popup_root_surface(&kind).ok().and_then(|root| {
            self.space
                .elements()
                .find(|w| w.wl_surface().map(|s| *s == root).unwrap_or(false))
                .cloned()
                .map(KeyboardFocusTarget::from)
                .or_else(|| {
                    self.space
                        .outputs()
                        .find_map(|o| {
                            let map = layer_map_for_output(o);
                            map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                                .cloned()
                        })
                        .map(KeyboardFocusTarget::LayerSurface)
                })
        }) {
            let ret = self.popups.grab_popup(root, kind, &seat, serial);

            if let Ok(mut grab) = ret {
                if let Some(keyboard) = seat.get_keyboard() {
                    if keyboard.is_grabbed()
                        && !(keyboard.has_grab(serial)
                            || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
                    {
                        grab.ungrab(PopupUngrabStrategy::All);
                        return;
                    }
                    keyboard.set_focus(self, grab.current_grab(), serial);
                    keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
                }
                if let Some(pointer) = seat.get_pointer() {
                    if pointer.is_grabbed()
                        && !(pointer.has_grab(serial)
                            || pointer
                                .has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
                    {
                        grab.ungrab(PopupUngrabStrategy::All);
                        return;
                    }
                    pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
                }
            }
        }
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    pub fn move_request_xdg(
        &mut self,
        surface: &ToplevelSurface,
        seat: &Seat<Self>,
        serial: Serial,
    ) {
        if let Some(touch) = seat.get_touch()
            && touch.has_grab(serial)
        {
            let start_data = touch.grab_start_data().unwrap();

            // If the client disconnects after requesting a move
            // we can just ignore the request
            let Some(window) = self.window_for_surface(surface.wl_surface()) else {
                return;
            };

            // If the focus was for a different surface, ignore the request.
            if start_data.focus.is_none()
                || !start_data
                    .focus
                    .as_ref()
                    .unwrap()
                    .0
                    .same_client_as(&surface.wl_surface().id())
            {
                return;
            }

            let mut initial_window_location = self.space.element_location(&window).unwrap();

            // If surface is maximized then unmaximize it
            let changed = surface.with_pending_state(|state| {
                if state.states.unset(xdg_toplevel::State::Maximized) {
                    state.size = None;
                    true
                } else {
                    false
                }
            });
            if changed {
                surface.send_configure();

                // NOTE: In real compositor mouse location should be mapped to a new window size
                // For example, you could:
                // 1) transform mouse pointer position from compositor space to window space (location relative)
                // 2) divide the x coordinate by width of the window to get the percentage
                //   - 0.0 would be on the far left of the window
                //   - 0.5 would be in middle of the window
                //   - 1.0 would be on the far right of the window
                // 3) multiply the percentage by new window width
                // 4) by doing that, drag will look a lot more natural
                //
                // but for anvil needs setting location to pointer location is fine
                initial_window_location = start_data.location.to_i32_round();
            }

            let grab = TouchMoveSurfaceGrab {
                start_data,
                window,
                initial_window_location,
            };

            touch.set_grab(self, grab, serial);
            return;
        }

        let pointer = seat.get_pointer().unwrap();

        // Check that this surface has a click grab.
        if !pointer.has_grab(serial) {
            return;
        }

        let start_data = pointer.grab_start_data().unwrap();

        // If the client disconnects after requesting a move
        // we can just ignore the request
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };

        // If the focus was for a different surface, ignore the request.
        if start_data.focus.is_none()
            || !start_data
                .focus
                .as_ref()
                .unwrap()
                .0
                .same_client_as(&surface.wl_surface().id())
        {
            return;
        }

        let mut initial_window_location = self.space.element_location(&window).unwrap();

        // If surface is maximized then unmaximize it
        let changed = surface.with_pending_state(|state| {
            if state.states.unset(xdg_toplevel::State::Maximized) {
                state.size = None;
                true
            } else {
                false
            }
        });
        if changed {
            surface.send_configure();

            // NOTE: In real compositor mouse location should be mapped to a new window size
            // For example, you could:
            // 1) transform mouse pointer position from compositor space to window space (location relative)
            // 2) divide the x coordinate by width of the window to get the percentage
            //   - 0.0 would be on the far left of the window
            //   - 0.5 would be in middle of the window
            //   - 1.0 would be on the far right of the window
            // 3) multiply the percentage by new window width
            // 4) by doing that, drag will look a lot more natural
            //
            // but for anvil needs setting location to pointer location is fine
            let pos = pointer.current_location();
            initial_window_location = (pos.x as i32, pos.y as i32).into();
        }

        let grab = PointerMoveSurfaceGrab {
            start_data,
            window,
            initial_window_location,
        };

        pointer.set_grab(self, grab, serial, Focus::Clear);
    }

    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some(window) = self.window_for_surface(&root) else {
            return;
        };

        let fullscreen_output = self.space.outputs().find(|output| {
            output
                .user_data()
                .get::<FullscreenSurface>()
                .and_then(|fullscreen| fullscreen.get())
                .as_ref()
                == Some(&window)
        });
        let (outputs_geo, origin, zoom, header) = if let Some(output) = fullscreen_output {
            let Some(geometry) = self.space.output_geometry(output) else {
                return;
            };
            // Fullscreen rendering starts the root surface at the output origin,
            // independent of the window's saved position on the canvas.
            (
                geometry,
                geometry.loc.to_f64() + window.0.geometry().loc.to_f64(),
                1.0,
                0,
            )
        } else {
            let Some(outputs_geo) = self
                .space
                .outputs_for_element(&window)
                .iter()
                .filter_map(|output| self.space.output_geometry(output))
                .reduce(|geometry, output| geometry.merge(output))
            else {
                return;
            };
            let Some(origin) = self.space.element_location(&window) else {
                return;
            };
            (
                outputs_geo,
                origin.to_f64(),
                window.zoom(),
                if window.decoration_state().is_ssd {
                    super::ssd::HEADER_BAR_HEIGHT
                } else {
                    0
                },
            )
        };

        // xdg_positioner uses the parent window geometry's native coordinates.
        // Output bounds are in screen coordinates, including camera zoom and SSD.
        let parent = get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        let local_x = |x: f64| (x - origin.x) / zoom - f64::from(parent.x);
        let local_y = |y: f64| {
            (y - origin.y) / zoom - f64::from(header) - f64::from(parent.y)
        };
        let left = local_x(f64::from(outputs_geo.loc.x)).ceil() as i32;
        let top = local_y(f64::from(outputs_geo.loc.y)).ceil() as i32;
        let right = local_x(f64::from(outputs_geo.loc.x) + f64::from(outputs_geo.size.w))
            .floor() as i32;
        let bottom = local_y(f64::from(outputs_geo.loc.y) + f64::from(outputs_geo.size.h))
            .floor() as i32;
        let target = Rectangle::<i32, Logical>::new(
            Point::from((left, top)),
            (
                right.saturating_sub(left).max(0),
                bottom.saturating_sub(top).max(0),
            )
                .into(),
        );

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

/// Should be called on `WlSurface::commit` of xdg toplevel
pub(super) fn handle_toplevel_commit(
    space: &mut Space<WindowElement>,
    surface: &WlSurface,
) -> Option<()> {
    let window = space
        .elements()
        .find(|w| w.wl_surface().as_deref() == Some(surface))
        .cloned()?;

    let mut window_loc = space.element_location(&window)?;
    let geometry = window.0.geometry();

    let new_loc = with_states(window.wl_surface().as_deref()?, |states| {
        let mut data = states.data_map.get::<RefCell<SurfaceData>>()?.borrow_mut();
        data.resize_state
            .committed_location(window_loc, geometry.size, window.zoom())
    })?;
    if new_loc != window_loc {
        window_loc = new_loc;
        space.map_element(window, window_loc, false);
    }

    Some(())
}
