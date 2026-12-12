use std::{cell::RefCell, os::unix::io::OwnedFd};

use smithay::{
    desktop::Window,
    input::pointer::Focus,
    utils::{Logical, Rectangle, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        selection::{
            SelectionTarget,
            data_device::{
                clear_data_device_selection, current_data_device_selection_userdata,
                request_data_device_client_selection, set_data_device_selection,
            },
            primary_selection::{
                clear_primary_selection, current_primary_selection_userdata,
                request_primary_client_selection, set_primary_selection,
            },
        },
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        X11Surface, X11Wm, XwmHandler,
        xwm::{Reorder, ResizeEdge as X11ResizeEdge, XwmId},
    },
};
use tracing::{error, trace};

use crate::{AnvilState, focus::KeyboardFocusTarget, state::Backend};

use super::{
    FullscreenSurface, PointerMoveSurfaceGrab, PointerResizeSurfaceGrab, ResizeData, ResizeState,
    SurfaceData, TouchMoveSurfaceGrab, WindowElement, fullscreen_output, maximized_size,
    place_new_window,
};

#[derive(Debug, Default)]
struct OldGeometry(RefCell<Option<Rectangle<i32, Logical>>>);
impl OldGeometry {
    pub fn save(&self, geo: Rectangle<i32, Logical>) {
        self.0.borrow_mut().get_or_insert(geo);
    }

    pub fn restore(&self) -> Option<Rectangle<i32, Logical>> {
        self.0.borrow_mut().take()
    }
}

impl<BackendData: Backend> XWaylandShellHandler for AnvilState<BackendData> {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }
}

impl<BackendData: Backend> XwmHandler for AnvilState<BackendData> {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().unwrap()
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}
    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, xwm: XwmId, window: X11Surface) {
        if let Err(error) = window.set_mapped(true) {
            error!(?error, "Failed to map X11 window");
            return;
        }
        let window = WindowElement(Window::new_x11_window(window));
        place_new_window(
            &mut self.space,
            self.pointer.current_location(),
            &window,
            true,
        );
        let Some(xsurface) = window.0.x11_surface() else {
            unreachable!()
        };
        // No Wayland buffer exists yet, so the public scene bounding box is
        // empty. Preserve the client's X11 size for its initial configure.
        let geometry = Rectangle::new(
            self.space.element_location(&window).unwrap_or_default(),
            xsurface.geometry().size,
        );
        if let Err(error) = xsurface.configure(geometry) {
            error!(?error, "Failed to configure new X11 window");
        }
        window.set_ssd(!xsurface.is_decorated());
        // Smithay reads pre-map EWMH state without issuing the corresponding
        // requests. Apply both states in order so leaving fullscreen restores
        // the maximized size, and leaving maximized restores the client size.
        let xsurface = xsurface.clone();
        if xsurface.is_maximized() {
            self.maximize_request_x11(&xsurface);
        }
        if xsurface.is_fullscreen() {
            self.fullscreen_request(xwm, xsurface);
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let location = window.last_configure().loc;
        let window = WindowElement(Window::new_x11_window(window));
        self.space.map_element(window, location, true);
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.remove_x11_window(&window);
        if !window.is_override_redirect()
            && let Err(error) = window.set_mapped(false)
        {
            error!(?error, "Failed to unmap X11 window");
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.remove_x11_window(&window);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _x: Option<i32>,
        _y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        // we just set the new size, but don't let windows move themselves around freely
        let mut geo = window.last_configure();
        if let Some(w) = w {
            geo.size.w = w as i32;
        }
        if let Some(h) = h {
            geo.size.h = h as i32;
        }
        let _ = window.configure(geo);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        // Managed positions belong to the world-coordinate scene. Their X11
        // frame coordinates can lag behind a camera move, and a later client
        // resize must not move the scene back to that old position.
        if !window.is_override_redirect() {
            return;
        }
        let Some(elem) = self
            .space
            .elements()
            .find(|e| matches!(e.0.x11_surface(), Some(w) if w == &window))
            .cloned()
        else {
            return;
        };
        self.space.map_element(elem, geometry.loc, false);
        // TODO: We don't properly handle the order of override-redirect windows here,
        //       they are always mapped top and then never reordered.
    }

    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.maximize_request_x11(&window);
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let Some(elem) = self
            .space
            .elements()
            .find(|e| matches!(e.0.x11_surface(), Some(w) if w == &window))
            .cloned()
        else {
            return;
        };

        window.set_maximized(false).unwrap();
        if let Some(old_geo) = window
            .user_data()
            .get::<OldGeometry>()
            .and_then(|data| data.restore())
        {
            window.configure(old_geo).unwrap();
            self.space.map_element(elem, old_geo.loc, false);
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let element = self
            .space
            .elements()
            .find(|element| element.0.x11_surface() == Some(&window))
            .cloned();
        let Some(element) = element else {
            return;
        };
        let Some((output, geometry)) = fullscreen_output(&element, None, &self.space) else {
            return;
        };
        if let Err(error) = window.set_fullscreen(true) {
            error!(?error, "Failed to fullscreen X11 window");
            return;
        }
        // Before the first buffer, geometry() falls back to last_configure.
        // Save it before sending the fullscreen configure, which replaces it.
        element.save_fullscreen();
        if let Err(error) = window.configure(geometry) {
            error!(?error, "Failed to size fullscreen X11 window");
            let _ = window.set_fullscreen(false);
            element.restore_fullscreen();
            return;
        }
        self.prepare_fullscreen(&element, &output);
        trace!("Fullscreening: {:?}", element);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let element = self
            .space
            .elements()
            .find(|element| element.0.x11_surface() == Some(&window))
            .cloned();
        let Some(element) = element else {
            return;
        };
        self.restore_x11_fullscreen(&element, &window);
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _button: u32,
        edges: X11ResizeEdge,
    ) {
        // luckily anvil only supports one seat anyway...
        let Some(start_data) = self.pointer.grab_start_data() else {
            return;
        };

        let Some(element) = self
            .space
            .elements()
            .find(|e| matches!(e.0.x11_surface(), Some(w) if w == &window))
        else {
            return;
        };

        let geometry = element.0.geometry();
        let loc = self.space.element_location(element).unwrap();
        let (initial_window_location, initial_window_size) = (loc, geometry.size);

        let Some(surface) = element.wl_surface() else {
            return;
        };
        with_states(&surface, move |states| {
            states
                .data_map
                .insert_if_missing(|| RefCell::new(SurfaceData::default()));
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

        drop(surface);
        let grab = PointerResizeSurfaceGrab {
            start_data,
            window: element.clone(),
            edges: edges.into(),
            initial_window_location,
            initial_window_size,
            last_window_size: initial_window_size,
        };

        let pointer = self.pointer.clone();
        pointer.set_grab(self, grab, SERIAL_COUNTER.next_serial(), Focus::Clear);
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        self.move_request_x11(&window)
    }

    fn allow_selection_access(&mut self, xwm: XwmId, _selection: SelectionTarget) -> bool {
        if let Some(keyboard) = self.seat.get_keyboard() {
            // check that an X11 window is focused
            if let Some(KeyboardFocusTarget::Window(w)) = keyboard.current_focus()
                && let Some(surface) = w.x11_surface()
                && surface.xwm_id().unwrap() == xwm
            {
                return true;
            }
        }
        false
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        match selection {
            SelectionTarget::Clipboard => {
                if let Err(err) = request_data_device_client_selection(&self.seat, mime_type, fd) {
                    error!(
                        ?err,
                        "Failed to request current wayland clipboard for Xwayland",
                    );
                }
            }
            SelectionTarget::Primary => {
                if let Err(err) = request_primary_client_selection(&self.seat, mime_type, fd) {
                    error!(
                        ?err,
                        "Failed to request current wayland primary selection for Xwayland",
                    );
                }
            }
        }
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        trace!(?selection, ?mime_types, "Got Selection from X11",);
        // TODO check, that focused windows is X11 window before doing this
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display_handle, &self.seat, mime_types, ())
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display_handle, &self.seat, mime_types, ())
            }
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&self.seat).is_some() {
                    clear_data_device_selection(&self.display_handle, &self.seat)
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&self.seat).is_some() {
                    clear_primary_selection(&self.display_handle, &self.seat)
                }
            }
        }
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        self.xwm = None;
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    fn restore_x11_fullscreen(&mut self, element: &WindowElement, window: &X11Surface) {
        if window.alive() {
            let _ = window.set_fullscreen(false);
        }
        if let Some(saved) = element.restore_fullscreen()
            && window.alive()
        {
            let location = self.space.element_location(element).unwrap_or_default();
            let _ = window.configure(Rectangle::new(location, saved.size));
        }
        for output in self.space.outputs().cloned().collect::<Vec<_>>() {
            if let Some(fullscreen) = output.user_data().get::<FullscreenSurface>()
                && fullscreen.get().as_ref() == Some(element)
            {
                fullscreen.clear();
                self.backend_data.reset_buffers(&output);
            }
        }
    }

    fn remove_x11_window(&mut self, window: &X11Surface) {
        let element = self
            .space
            .elements()
            .find(|element| element.0.x11_surface() == Some(window))
            .cloned();
        let Some(element) = element else {
            return;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus().as_ref() == Some(&KeyboardFocusTarget::from(element.clone())) {
            keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        }
        // X11 unmap keeps the client alive, while destroy can arrive without
        // a preceding unmap. Both paths must release output ownership and focus
        // before removing the element that identifies them.
        self.restore_x11_fullscreen(&element, window);
        self.space.unmap_elem(&element);
        self.flacy.pointer_focus_dirty = true;
    }

    pub fn maximize_request_x11(&mut self, window: &X11Surface) {
        let Some(elem) = self
            .space
            .elements()
            .find(|e| matches!(e.0.x11_surface(), Some(w) if w == window))
            .cloned()
        else {
            return;
        };

        let Some(location) = self.space.element_location(&elem) else {
            return;
        };
        // The scene bounding box is scaled and includes SSD. Restore the native
        // client size, otherwise each maximize cycle changes the client's size.
        let old_geo = Rectangle::new(location, elem.0.geometry().size);
        let Some((output, geometry)) = fullscreen_output(&elem, None, &self.space) else {
            return;
        };
        let zone = smithay::desktop::layer_map_for_output(&output).non_exclusive_zone();
        // A pre-map maximize request precedes the first scene projection.
        let zoom = elem
            .view()
            .map_or(self.flacy.scene.camera.zoom, |view| view.zoom);
        let size = maximized_size(zone.size, zoom, elem.decoration_state().is_ssd);
        let geometry = Rectangle::new(geometry.loc + zone.loc, size);
        if let Err(error) = window.set_maximized(true) {
            error!(?error, "Failed to maximize X11 window");
            return;
        }
        if let Err(error) = window.configure(geometry) {
            error!(?error, "Failed to size maximized X11 window");
            let _ = window.set_maximized(false);
            return;
        }
        window.user_data().insert_if_missing(OldGeometry::default);
        window
            .user_data()
            .get::<OldGeometry>()
            .unwrap()
            .save(old_geo);
        self.space.map_element(elem, geometry.loc, false);
    }

    pub fn move_request_x11(&mut self, window: &X11Surface) {
        if let Some(touch) = self.seat.get_touch()
            && let Some(start_data) = touch.grab_start_data()
        {
            let element = self
                .space
                .elements()
                .find(|e| matches!(e.0.x11_surface(), Some(w) if w == window));

            if let Some(element) = element {
                let mut initial_window_location = self.space.element_location(element).unwrap();

                // If surface is maximized then unmaximize it
                if window.is_maximized() {
                    window.set_maximized(false).unwrap();
                    let pos = start_data.location;
                    initial_window_location = (pos.x as i32, pos.y as i32).into();
                    if let Some(old_geo) = window
                        .user_data()
                        .get::<OldGeometry>()
                        .and_then(|data| data.restore())
                    {
                        window
                            .configure(Rectangle::new(initial_window_location, old_geo.size))
                            .unwrap();
                    }
                }

                let grab = TouchMoveSurfaceGrab {
                    start_data,
                    window: element.clone(),
                    initial_window_location,
                };

                touch.set_grab(self, grab, SERIAL_COUNTER.next_serial());
                return;
            }
        }

        // luckily anvil only supports one seat anyway...
        let Some(start_data) = self.pointer.grab_start_data() else {
            return;
        };

        let Some(element) = self
            .space
            .elements()
            .find(|e| matches!(e.0.x11_surface(), Some(w) if w == window))
        else {
            return;
        };

        let mut initial_window_location = self.space.element_location(element).unwrap();

        // If surface is maximized then unmaximize it
        if window.is_maximized() {
            window.set_maximized(false).unwrap();
            let pos = self.pointer.current_location();
            initial_window_location = (pos.x as i32, pos.y as i32).into();
            if let Some(old_geo) = window
                .user_data()
                .get::<OldGeometry>()
                .and_then(|data| data.restore())
            {
                window
                    .configure(Rectangle::new(initial_window_location, old_geo.size))
                    .unwrap();
            }
        }

        let grab = PointerMoveSurfaceGrab {
            start_data,
            window: element.clone(),
            initial_window_location,
        };

        let pointer = self.pointer.clone();
        pointer.set_grab(self, grab, SERIAL_COUNTER.next_serial(), Focus::Clear);
    }
}
