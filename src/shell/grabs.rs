use std::cell::RefCell;

use smithay::{
    desktop::WindowSurface,
    input::{
        pointer::{
            AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent,
            GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
            GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent,
            GrabStartData as PointerGrabStartData, MotionEvent, PointerGrab, PointerInnerHandle,
            RelativeMotionEvent,
        },
        touch::{GrabStartData as TouchGrabStartData, TouchGrab},
    },
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel,
    utils::{IsAlive, Logical, Point, Serial, Size},
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};
#[cfg(feature = "xwayland")]
use smithay::{utils::Rectangle, xwayland::xwm::ResizeEdge as X11ResizeEdge};

use super::{SurfaceData, WindowElement};
use crate::{
    focus::PointerFocusTarget,
    state::{AnvilState, Backend},
};

pub struct PointerMoveSurfaceGrab<BackendData: Backend + 'static> {
    pub start_data: PointerGrabStartData<AnvilState<BackendData>>,
    pub window: WindowElement,
    pub initial_window_location: Point<i32, Logical>,
}

impl<BackendData: Backend> PointerGrab<AnvilState<BackendData>>
    for PointerMoveSurfaceGrab<BackendData>
{
    fn motion(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        _focus: Option<(PointerFocusTarget, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // While the grab is active, no client has pointer focus
        handle.motion(data, None, event);

        if !self.window.alive()
            || !self.window.is_mapped()
            || data.space.element_location(&self.window).is_none()
        {
            handle.unset_grab(self, data, event.serial, event.time, true);
            return;
        }

        let delta = event.location - self.start_data.location;
        let new_location = self.initial_window_location.to_f64() + delta;

        data.space
            .map_element(self.window.clone(), new_location.to_i32_round(), true);
    }

    fn relative_motion(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        focus: Option<(PointerFocusTarget, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() {
            if data.space.element_location(&self.window) != Some(self.initial_window_location) {
                data.finish_window_move(&self.window);
            }
            // No more buttons are pressed, release the grab.
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        details: AxisFrame,
    ) {
        handle.axis(data, details)
    }

    fn frame(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
    ) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<AnvilState<BackendData>> {
        &self.start_data
    }

    fn unset(&mut self, _data: &mut AnvilState<BackendData>) {}
}

/// Smithay only cancels contacts with a pending frame. Replaying each current
/// position makes a cancellation after a completed frame reach every contact,
/// without turning it into a successful touch-up (for example on an SSD button).
fn cancel_touch_contacts<BackendData: Backend>(
    data: &mut AnvilState<BackendData>,
    handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
    start_data: &TouchGrabStartData<AnvilState<BackendData>>,
) {
    let mut positions = data.active_touch_positions();
    if positions.is_empty() {
        positions.push((start_data.slot, start_data.location));
    }
    let time = smithay::backend::input::InputTime::now();
    for (slot, location) in positions {
        handle.motion(data, None, &smithay::input::touch::MotionEvent { slot, location, time });
    }
    handle.cancel(data);
    data.clear_active_touches();
}

pub struct TouchMoveSurfaceGrab<BackendData: Backend + 'static> {
    pub start_data: TouchGrabStartData<AnvilState<BackendData>>,
    pub window: WindowElement,
    pub initial_window_location: Point<i32, Logical>,
}

impl<BackendData: Backend> TouchGrab<AnvilState<BackendData>>
    for TouchMoveSurfaceGrab<BackendData>
{
    fn down(
        &mut self,
        _data: &mut AnvilState<BackendData>,
        _handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        _focus: Option<(
            <AnvilState<BackendData> as smithay::input::SeatHandler>::TouchFocus,
            Point<f64, Logical>,
        )>,
        _event: &smithay::input::touch::DownEvent,
    ) {
    }

    fn up(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        event: &smithay::input::touch::UpEvent,
    ) {
        if event.slot != self.start_data.slot {
            return;
        }

        handle.up(data, event);
        if data.space.element_location(&self.window) != Some(self.initial_window_location) {
            data.finish_window_move(&self.window);
        }
        handle.unset_grab(self, data);
    }

    fn motion(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        _focus: Option<(
            <AnvilState<BackendData> as smithay::input::SeatHandler>::TouchFocus,
            Point<f64, Logical>,
        )>,
        event: &smithay::input::touch::MotionEvent,
    ) {
        if event.slot != self.start_data.slot {
            return;
        }

        if !self.window.alive()
            || !self.window.is_mapped()
            || data.space.element_location(&self.window).is_none()
        {
            handle.unset_grab(self, data);
            return;
        }

        let delta = event.location - self.start_data.location;
        let new_location = self.initial_window_location.to_f64() + delta;
        data.space
            .map_element(self.window.clone(), new_location.to_i32_round(), true);
    }

    fn frame(
        &mut self,
        _data: &mut AnvilState<BackendData>,
        _handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
    ) {
    }

    fn cancel(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
    ) {
        cancel_touch_contacts(data, handle, &self.start_data);
        handle.unset_grab(self, data);
    }

    fn shape(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        event: &smithay::input::touch::ShapeEvent,
    ) {
        handle.shape(data, event);
    }

    fn orientation(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        event: &smithay::input::touch::OrientationEvent,
    ) {
        handle.orientation(data, event);
    }

    fn start_data(&self) -> &smithay::input::touch::GrabStartData<AnvilState<BackendData>> {
        &self.start_data
    }

    fn unset(&mut self, _data: &mut AnvilState<BackendData>) {}
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ResizeEdge: u32 {
        const NONE = 0;
        const TOP = 1;
        const BOTTOM = 2;
        const LEFT = 4;
        const TOP_LEFT = 5;
        const BOTTOM_LEFT = 6;
        const RIGHT = 8;
        const TOP_RIGHT = 9;
        const BOTTOM_RIGHT = 10;
    }
}

impl From<xdg_toplevel::ResizeEdge> for ResizeEdge {
    #[inline]
    fn from(x: xdg_toplevel::ResizeEdge) -> Self {
        Self::from_bits(x as u32).unwrap()
    }
}

impl From<ResizeEdge> for xdg_toplevel::ResizeEdge {
    #[inline]
    fn from(x: ResizeEdge) -> Self {
        Self::try_from(x.bits()).unwrap()
    }
}

#[cfg(feature = "xwayland")]
impl From<X11ResizeEdge> for ResizeEdge {
    #[inline]
    fn from(edge: X11ResizeEdge) -> Self {
        match edge {
            X11ResizeEdge::Bottom => ResizeEdge::BOTTOM,
            X11ResizeEdge::BottomLeft => ResizeEdge::BOTTOM_LEFT,
            X11ResizeEdge::BottomRight => ResizeEdge::BOTTOM_RIGHT,
            X11ResizeEdge::Left => ResizeEdge::LEFT,
            X11ResizeEdge::Right => ResizeEdge::RIGHT,
            X11ResizeEdge::Top => ResizeEdge::TOP,
            X11ResizeEdge::TopLeft => ResizeEdge::TOP_LEFT,
            X11ResizeEdge::TopRight => ResizeEdge::TOP_RIGHT,
        }
    }
}

/// Information about the resize operation.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ResizeData {
    /// The edges the surface is being resized with.
    pub edges: ResizeEdge,
    /// The initial window location.
    pub initial_window_location: Point<i32, Logical>,
    /// The initial window size (geometry width and height).
    pub initial_window_size: Size<i32, Logical>,
}

impl ResizeData {
    /// Preserve the opposite edge in screen coordinates while the client reports
    /// its new size in unscaled surface coordinates.
    pub(crate) fn anchored_location(
        self,
        mut current: Point<i32, Logical>,
        size: Size<i32, Logical>,
        zoom: f64,
    ) -> Point<i32, Logical> {
        if self.edges.intersects(ResizeEdge::LEFT) {
            current.x = (f64::from(self.initial_window_location.x)
                + (f64::from(self.initial_window_size.w) - f64::from(size.w)) * zoom)
                .round() as i32;
        }
        if self.edges.intersects(ResizeEdge::TOP) {
            current.y = (f64::from(self.initial_window_location.y)
                + (f64::from(self.initial_window_size.h) - f64::from(size.h)) * zoom)
                .round() as i32;
        }
        current
    }
}

/// State of the resize operation.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Default)]
pub enum ResizeState {
    /// The surface is not being resized.
    #[default]
    NotResizing,
    /// The surface is currently being resized.
    Resizing(ResizeData),
    /// The resize has finished, and the surface needs to ack the final configure.
    WaitingForFinalAck(ResizeData, Serial),
    /// The resize has finished, and the surface needs to commit its final state.
    WaitingForCommit(ResizeData),
}

impl ResizeState {
    /// Keep the opposite edge anchored until the client commits the final size.
    /// Clients may skip intermediate configures or respond after button release.
    pub(crate) fn committed_location(
        &mut self,
        current: Point<i32, Logical>,
        size: Size<i32, Logical>,
        zoom: f64,
    ) -> Option<Point<i32, Logical>> {
        let data = match *self {
            Self::NotResizing => return None,
            Self::Resizing(data) | Self::WaitingForFinalAck(data, _) => data,
            Self::WaitingForCommit(data) => {
                *self = Self::NotResizing;
                data
            }
        };
        Some(data.anchored_location(current, size, zoom))
    }
}

/// Complete the resize for every way the grab can end, including replacement
/// and cancellation. Keep the anchor until the client commits its final size.
fn finish_resize<BackendData: Backend>(
    data: &mut AnvilState<BackendData>,
    window: &WindowElement,
    resize: ResizeData,
    last_window_size: Size<i32, Logical>,
) {
    if !window.alive() {
        return;
    }
    let Some(surface) = window.wl_surface() else {
        return;
    };
    let owns_resize = with_states(&surface, |states| {
        states
            .data_map
            .get::<RefCell<SurfaceData>>()
            .is_some_and(|state| state.borrow().resize_state == ResizeState::Resizing(resize))
    });
    if !owns_resize {
        return;
    }

    let location = data.space.element_location(window);
    if !window.is_mapped() || location.is_none() {
        // An unmapped surface has no final buffer to wait for. Do not retain an
        // old anchor if the same live surface is mapped again later.
        match window.0.underlying_surface() {
            WindowSurface::Wayland(xdg) => {
                xdg.with_pending_state(|state| {
                    state.states.unset(xdg_toplevel::State::Resizing);
                });
            }
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(_) => {}
        }
        with_states(&surface, |states| {
            states
                .data_map
                .get::<RefCell<SurfaceData>>()
                .unwrap()
                .borrow_mut()
                .resize_state = ResizeState::NotResizing;
        });
        return;
    }

    let location =
        resize.anchored_location(location.unwrap(), window.0.geometry().size, window.zoom());
    if resize.edges.intersects(ResizeEdge::TOP_LEFT) {
        data.space.map_element(window.clone(), location, true);
    }

    let final_state = match window.0.underlying_surface() {
        WindowSurface::Wayland(xdg) => {
            xdg.with_pending_state(|state| {
                state.states.unset(xdg_toplevel::State::Resizing);
                state.size = Some(last_window_size);
            });
            ResizeState::WaitingForFinalAck(resize, xdg.send_configure())
        }
        #[cfg(feature = "xwayland")]
        WindowSurface::X11(x11) => {
            if let Err(error) =
                x11.configure_with_sync(Rectangle::new(location, last_window_size), None)
            {
                tracing::warn!(?error, "Failed to resize X11 window");
            }
            ResizeState::WaitingForCommit(resize)
        }
    };
    with_states(&surface, |states| {
        states
            .data_map
            .get::<RefCell<SurfaceData>>()
            .unwrap()
            .borrow_mut()
            .resize_state = final_state;
    });
}

pub struct PointerResizeSurfaceGrab<BackendData: Backend + 'static> {
    pub start_data: PointerGrabStartData<AnvilState<BackendData>>,
    pub window: WindowElement,
    pub edges: ResizeEdge,
    pub initial_window_location: Point<i32, Logical>,
    pub initial_window_size: Size<i32, Logical>,
    pub last_window_size: Size<i32, Logical>,
}

impl<BackendData: Backend> PointerGrab<AnvilState<BackendData>>
    for PointerResizeSurfaceGrab<BackendData>
{
    fn motion(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        _focus: Option<(PointerFocusTarget, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // While the grab is active, no client has pointer focus
        handle.motion(data, None, event);

        // It is impossible to get `min_size` and `max_size` of dead toplevel, so we return early.
        if !self.window.alive()
            || !self.window.is_mapped()
            || data.space.element_location(&self.window).is_none()
        {
            handle.unset_grab(self, data, event.serial, event.time, true);
            return;
        }

        let delta = event.location - self.start_data.location;
        let (mut dx, mut dy) = (delta.x / self.window.zoom(), delta.y / self.window.zoom());

        let mut new_window_width = self.initial_window_size.w;
        let mut new_window_height = self.initial_window_size.h;

        let left_right = ResizeEdge::LEFT | ResizeEdge::RIGHT;
        let top_bottom = ResizeEdge::TOP | ResizeEdge::BOTTOM;

        if self.edges.intersects(left_right) {
            if self.edges.intersects(ResizeEdge::LEFT) {
                dx = -dx;
            }

            new_window_width = (self.initial_window_size.w as f64 + dx) as i32;
        }

        if self.edges.intersects(top_bottom) {
            if self.edges.intersects(ResizeEdge::TOP) {
                dy = -dy;
            }

            new_window_height = (self.initial_window_size.h as f64 + dy) as i32;
        }

        let (min_size, max_size) = if let Some(surface) = self.window.wl_surface() {
            with_states(&surface, |states| {
                let mut guard = states.cached_state.get::<SurfaceCachedState>();
                let data = guard.current();
                (data.min_size, data.max_size)
            })
        } else {
            ((0, 0).into(), (0, 0).into())
        };

        let min_width = min_size.w.max(1);
        let min_height = min_size.h.max(1);
        let max_width = if max_size.w == 0 {
            i32::MAX
        } else {
            max_size.w
        };
        let max_height = if max_size.h == 0 {
            i32::MAX
        } else {
            max_size.h
        };

        new_window_width = new_window_width.max(min_width).min(max_width);
        new_window_height = new_window_height.max(min_height).min(max_height);

        self.last_window_size = (new_window_width, new_window_height).into();

        match &self.window.0.underlying_surface() {
            WindowSurface::Wayland(xdg) => {
                xdg.with_pending_state(|state| {
                    state.states.set(xdg_toplevel::State::Resizing);
                    state.size = Some(self.last_window_size);
                });
                xdg.send_pending_configure();
            }
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(x11) => {
                let location = data.space.element_location(&self.window).unwrap();
                if let Err(error) =
                    x11.configure_with_sync(Rectangle::new(location, self.last_window_size), None)
                {
                    tracing::warn!(?error, "Failed to resize X11 window");
                }
            }
        }
    }

    fn relative_motion(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        focus: Option<(PointerFocusTarget, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() {
            // No more buttons are pressed, release the grab.
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        details: AxisFrame,
    ) {
        handle.axis(data, details)
    }

    fn frame(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
    ) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut PointerInnerHandle<'_, AnvilState<BackendData>>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<AnvilState<BackendData>> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut AnvilState<BackendData>) {
        finish_resize(
            data,
            &self.window,
            ResizeData {
                edges: self.edges,
                initial_window_location: self.initial_window_location,
                initial_window_size: self.initial_window_size,
            },
            self.last_window_size,
        );
    }
}

pub struct TouchResizeSurfaceGrab<BackendData: Backend + 'static> {
    pub start_data: TouchGrabStartData<AnvilState<BackendData>>,
    pub window: WindowElement,
    pub edges: ResizeEdge,
    pub initial_window_location: Point<i32, Logical>,
    pub initial_window_size: Size<i32, Logical>,
    pub last_window_size: Size<i32, Logical>,
}

impl<BackendData: Backend> TouchGrab<AnvilState<BackendData>>
    for TouchResizeSurfaceGrab<BackendData>
{
    fn down(
        &mut self,
        _data: &mut AnvilState<BackendData>,
        _handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        _focus: Option<(
            <AnvilState<BackendData> as smithay::input::SeatHandler>::TouchFocus,
            Point<f64, Logical>,
        )>,
        _event: &smithay::input::touch::DownEvent,
    ) {
    }

    fn up(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        event: &smithay::input::touch::UpEvent,
    ) {
        // Other contacts may already have been down when this grab started.
        handle.up(data, event);
        if event.slot != self.start_data.slot {
            return;
        }
        handle.unset_grab(self, data);
    }

    fn motion(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        _focus: Option<(
            <AnvilState<BackendData> as smithay::input::SeatHandler>::TouchFocus,
            Point<f64, Logical>,
        )>,
        event: &smithay::input::touch::MotionEvent,
    ) {
        if event.slot != self.start_data.slot {
            return;
        }

        // It is impossible to get `min_size` and `max_size` of dead toplevel, so we return early.
        if !self.window.alive()
            || !self.window.is_mapped()
            || data.space.element_location(&self.window).is_none()
        {
            handle.unset_grab(self, data);
            return;
        }

        let delta = event.location - self.start_data.location;
        let (mut dx, mut dy) = (delta.x / self.window.zoom(), delta.y / self.window.zoom());

        let mut new_window_width = self.initial_window_size.w;
        let mut new_window_height = self.initial_window_size.h;

        let left_right = ResizeEdge::LEFT | ResizeEdge::RIGHT;
        let top_bottom = ResizeEdge::TOP | ResizeEdge::BOTTOM;

        if self.edges.intersects(left_right) {
            if self.edges.intersects(ResizeEdge::LEFT) {
                dx = -dx;
            }

            new_window_width = (self.initial_window_size.w as f64 + dx) as i32;
        }

        if self.edges.intersects(top_bottom) {
            if self.edges.intersects(ResizeEdge::TOP) {
                dy = -dy;
            }

            new_window_height = (self.initial_window_size.h as f64 + dy) as i32;
        }

        let (min_size, max_size) = if let Some(surface) = self.window.wl_surface() {
            with_states(&surface, |states| {
                let mut guard = states.cached_state.get::<SurfaceCachedState>();
                let data = guard.current();
                (data.min_size, data.max_size)
            })
        } else {
            ((0, 0).into(), (0, 0).into())
        };

        let min_width = min_size.w.max(1);
        let min_height = min_size.h.max(1);
        let max_width = if max_size.w == 0 {
            i32::MAX
        } else {
            max_size.w
        };
        let max_height = if max_size.h == 0 {
            i32::MAX
        } else {
            max_size.h
        };

        new_window_width = new_window_width.max(min_width).min(max_width);
        new_window_height = new_window_height.max(min_height).min(max_height);

        self.last_window_size = (new_window_width, new_window_height).into();

        match self.window.0.underlying_surface() {
            WindowSurface::Wayland(xdg) => {
                xdg.with_pending_state(|state| {
                    state.states.set(xdg_toplevel::State::Resizing);
                    state.size = Some(self.last_window_size);
                });
                xdg.send_pending_configure();
            }
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(x11) => {
                let location = data.space.element_location(&self.window).unwrap();
                if let Err(error) =
                    x11.configure_with_sync(Rectangle::new(location, self.last_window_size), None)
                {
                    tracing::warn!(?error, "Failed to resize X11 window");
                }
            }
        }
    }

    fn frame(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
    ) {
        handle.frame(data);
    }

    fn cancel(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
    ) {
        cancel_touch_contacts(data, handle, &self.start_data);
        handle.unset_grab(self, data);
    }

    fn shape(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        event: &smithay::input::touch::ShapeEvent,
    ) {
        handle.shape(data, event);
    }

    fn orientation(
        &mut self,
        data: &mut AnvilState<BackendData>,
        handle: &mut smithay::input::touch::TouchInnerHandle<'_, AnvilState<BackendData>>,
        event: &smithay::input::touch::OrientationEvent,
    ) {
        handle.orientation(data, event);
    }

    fn start_data(&self) -> &smithay::input::touch::GrabStartData<AnvilState<BackendData>> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut AnvilState<BackendData>) {
        finish_resize(
            data,
            &self.window,
            ResizeData {
                edges: self.edges,
                initial_window_location: self.initial_window_location,
                initial_window_size: self.initial_window_size,
            },
            self.last_window_size,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real resources and a real Seat exercise grab teardown without an EGL or
    // input device. A one-pixel buffer plus viewporter supplies mapped geometry.
    mod lifecycle {
        use super::*;
        use smithay::{
            backend::input::{InputTime, TouchSlot},
            input::touch::{DownEvent, MotionEvent as TouchMotionEvent, UpEvent},
            reexports::{
                calloop::EventLoop,
                wayland_server::{Display, protocol::wl_surface::WlSurface},
            },
            utils::SERIAL_COUNTER,
        };
        use std::{
            io::{ErrorKind, Read, Write},
            os::unix::net::UnixStream,
            sync::Arc,
            time::Duration,
        };

        #[derive(Debug)]
        struct TestBackend;
        impl Backend for TestBackend {
            fn seat_name(&self) -> String {
                "resize-test".into()
            }
            fn reset_buffers(&mut self, _: &smithay::output::Output) {}
            fn early_import(&mut self, _: &WlSurface) {}
            fn update_led_state(&mut self, _: smithay::input::keyboard::LedState) {}
        }

        struct Fixture {
            state: AnvilState<TestBackend>,
            event_loop: EventLoop<'static, AnvilState<TestBackend>>,
            connection: UnixStream,
            pending: Vec<u8>,
            events: Vec<(u32, u16, Vec<u8>)>,
            next_id: u32,
            surface: u32,
            xdg: u32,
            top: u32,
            viewport: u32,
            seat: u32,
            touch: u32,
            window: Option<WindowElement>,
        }

        fn words(values: &[u32]) -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_ne_bytes())
                .collect()
        }

        fn word(bytes: &[u8]) -> u32 {
            u32::from_ne_bytes(bytes[..4].try_into().unwrap())
        }

        impl Fixture {
            fn new() -> Self {
                let event_loop = EventLoop::try_new().unwrap();
                let display = Display::new().unwrap();
                let mut state = AnvilState::init(display, event_loop.handle(), TestBackend, false);
                state.seat.add_touch();
                let (connection, server) = UnixStream::pair().unwrap();
                state
                    .display_handle
                    .insert_client(server, Arc::new(crate::ClientState::default()))
                    .unwrap();
                connection.set_nonblocking(true).unwrap();
                let mut fixture = Self {
                    state,
                    event_loop,
                    connection,
                    pending: Vec::new(),
                    events: Vec::new(),
                    next_id: 2,
                    surface: 0,
                    xdg: 0,
                    top: 0,
                    viewport: 0,
                    seat: 0,
                    touch: 0,
                    window: None,
                };
                let registry = fixture.id();
                fixture.request(1, 1, &[registry]);
                fixture.roundtrip();
                let compositor = fixture.bind(registry, "wl_compositor", 4);
                let shell = fixture.bind(registry, "xdg_wm_base", 1);
                let pixel = fixture.bind(registry, "wp_single_pixel_buffer_manager_v1", 1);
                let viewporter = fixture.bind(registry, "wp_viewporter", 1);
                fixture.seat = fixture.bind(registry, "wl_seat", 5);
                fixture.touch = fixture.id();
                fixture.request(fixture.seat, 2, &[fixture.touch]);
                fixture.surface = fixture.id();
                fixture.xdg = fixture.id();
                fixture.top = fixture.id();
                fixture.viewport = fixture.id();
                fixture.request(compositor, 0, &[fixture.surface]);
                fixture.request(shell, 2, &[fixture.xdg, fixture.surface]);
                fixture.request(fixture.xdg, 1, &[fixture.top]);
                fixture.request(viewporter, 1, &[fixture.viewport, fixture.surface]);
                fixture.request(fixture.viewport, 2, &[200, 120]);
                fixture.request(fixture.surface, 6, &[]);
                fixture.roundtrip();
                let serial = fixture.configure_serial();
                fixture.request(fixture.xdg, 4, &[serial]);
                let buffer = fixture.id();
                fixture.request(pixel, 1, &[buffer, u32::MAX, 0, 0, u32::MAX]);
                fixture.request(fixture.surface, 1, &[buffer, 0, 0]);
                fixture.request(fixture.surface, 6, &[]);
                fixture.roundtrip();
                let window = fixture.state.space.elements().next().unwrap().clone();
                assert!(window.is_mapped());
                assert_eq!(window.0.geometry().size, (200, 120).into());
                fixture.window = Some(window);
                fixture
            }

            fn id(&mut self) -> u32 {
                let id = self.next_id;
                self.next_id += 1;
                id
            }

            fn request(&mut self, object: u32, opcode: u16, args: &[u32]) {
                self.request_bytes(object, opcode, &words(args));
            }

            fn request_bytes(&mut self, object: u32, opcode: u16, payload: &[u8]) {
                let mut message = words(&[
                    object,
                    (((8 + payload.len()) as u32) << 16) | u32::from(opcode),
                ]);
                message.extend_from_slice(payload);
                self.connection.write_all(&message).unwrap();
            }

            fn bind(&mut self, registry: u32, name: &str, version: u32) -> u32 {
                let global = self
                    .events
                    .iter()
                    .find_map(|(object, opcode, payload)| {
                        (*object == registry
                            && *opcode == 0
                            && &payload[8..8 + word(&payload[4..]) as usize - 1] == name.as_bytes())
                        .then(|| word(payload))
                    })
                    .unwrap();
                let id = self.id();
                let mut payload = words(&[global, name.len() as u32 + 1]);
                payload.extend_from_slice(name.as_bytes());
                payload.push(0);
                payload.resize(payload.len().next_multiple_of(4), 0);
                payload.extend(words(&[version, id]));
                self.request_bytes(registry, 0, &payload);
                id
            }

            fn roundtrip(&mut self) {
                let callback = self.id();
                self.request(1, 0, &[callback]);
                for _ in 0..100 {
                    self.event_loop
                        .dispatch(Duration::from_millis(1), &mut self.state)
                        .unwrap();
                    self.state.display_handle.flush_clients().unwrap();
                    let mut bytes = [0u8; 8192];
                    loop {
                        match self.connection.read(&mut bytes) {
                            Ok(0) => panic!("Wayland client disconnected"),
                            Ok(size) => self.pending.extend_from_slice(&bytes[..size]),
                            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                            Err(error) => panic!("Wayland read failed: {error}"),
                        }
                    }
                    while self.pending.len() >= 8 {
                        let object = word(&self.pending);
                        let header = word(&self.pending[4..]);
                        let size = (header >> 16) as usize;
                        if self.pending.len() < size {
                            break;
                        }
                        let payload = self.pending[8..size].to_vec();
                        let opcode = header as u16;
                        assert!(
                            object != 1 || opcode != 0,
                            "Wayland protocol error: {payload:?}"
                        );
                        self.events.push((object, opcode, payload));
                        self.pending.drain(..size);
                    }
                    if self.events.iter().any(|(object, _, _)| *object == callback) {
                        return;
                    }
                }
                panic!("Wayland roundtrip timed out");
            }

            fn configure_serial(&self) -> u32 {
                self.events
                    .iter()
                    .rev()
                    .find_map(|(object, opcode, payload)| {
                        (*object == self.xdg && *opcode == 0).then(|| word(payload))
                    })
                    .unwrap()
            }

            fn window(&self) -> WindowElement {
                self.window.as_ref().unwrap().clone()
            }

            fn resize_state(&self) -> ResizeState {
                with_states(&self.window().wl_surface().unwrap(), |states| {
                    states
                        .data_map
                        .get::<RefCell<SurfaceData>>()
                        .unwrap()
                        .borrow()
                        .resize_state
                })
            }

            fn start_touch_resize(&mut self) -> Serial {
                let window = self.window();
                let location = self.state.space.element_location(&window).unwrap();
                let serial = SERIAL_COUNTER.next_serial();
                self.state.dispatch_touch_down(
                    Some((
                        window.wl_surface().unwrap().into_owned().into(),
                        location.to_f64(),
                    )),
                    &DownEvent {
                        slot: TouchSlot::from(Some(0)),
                        location: location.to_f64() + Point::from((10.0, 10.0)),
                        serial,
                        time: InputTime::now(),
                    },
                );
                self.state.seat.get_touch().unwrap().frame(&mut self.state);
                // Request resize through xdg-shell using the real down serial.
                self.request(self.top, 6, &[self.seat, u32::from(serial), 5]);
                self.roundtrip();
                self.state.dispatch_touch_motion(
                    None,
                    &TouchMotionEvent {
                        slot: TouchSlot::from(Some(0)),
                        location: location.to_f64(),
                        time: InputTime::now(),
                    },
                );
                self.state.seat.get_touch().unwrap().frame(&mut self.state);
                self.roundtrip();
                assert!(matches!(self.resize_state(), ResizeState::Resizing(_)));
                serial
            }

            fn finish_and_commit(&mut self, expected_size: (u32, u32)) {
                let configures = self.events.iter().filter(|(object, opcode, _)|
                    *object == self.top && *opcode == 0).count();
                self.roundtrip();
                assert_eq!(self.events.iter().filter(|(object, opcode, _)|
                    *object == self.top && *opcode == 0).count(), configures + 1,
                    "Resize termination must send exactly one final configure");
                assert!(matches!(
                    self.resize_state(),
                    ResizeState::WaitingForFinalAck(_, _)
                ));
                let (_, _, payload) = self
                    .events
                    .iter()
                    .rev()
                    .find(|(object, opcode, _)| *object == self.top && *opcode == 0)
                    .unwrap();
                assert_eq!((word(payload), word(&payload[4..])), expected_size);
                let states_len = word(&payload[8..]) as usize;
                assert!(
                    !payload[12..12 + states_len]
                        .chunks_exact(4)
                        .any(|state| word(state) == 3),
                    "Final configure retained Resizing"
                );
                self.request(self.xdg, 4, &[self.configure_serial()]);
                self.request(self.surface, 6, &[]);
                self.roundtrip();
                assert_eq!(self.resize_state(), ResizeState::NotResizing);
                let location = self.state.space.element_location(&self.window()).unwrap();
                self.request(self.viewport, 2, &[260, 160]);
                self.request(self.surface, 6, &[]);
                self.roundtrip();
                assert_eq!(
                    self.state.space.element_location(&self.window()),
                    Some(location),
                    "An ordinary commit reused the old resize anchor"
                );
            }
        }

        #[test]
        fn touch_resize_up_releases_contact_and_finishes_configure() {
            let mut fixture = Fixture::new();
            fixture.start_touch_resize();
            let touch = fixture.state.seat.get_touch().unwrap();
            fixture.state.dispatch_touch_up(
                &UpEvent {
                    slot: TouchSlot::from(Some(0)),
                    serial: SERIAL_COUNTER.next_serial(),
                    time: InputTime::now(),
                },
            );
            touch.frame(&mut fixture.state);
            fixture.finish_and_commit((210, 130));
            assert_eq!(
                fixture
                    .events
                    .iter()
                    .filter(|(object, opcode, _)| *object == fixture.touch && *opcode == 1)
                    .count(),
                1,
                "wl_touch.down did not receive its matching up"
            );
        }

        #[test]
        fn touch_resize_cancel_finishes_configure_and_clears_anchor() {
            let mut fixture = Fixture::new();
            fixture.start_touch_resize();
            let touch = fixture.state.seat.get_touch().unwrap();
            touch.cancel(&mut fixture.state);
            assert!(!touch.is_grabbed());
            fixture.finish_and_commit((210, 130));
            assert!(
                fixture
                    .events
                    .iter()
                    .any(|(object, opcode, _)| *object == fixture.touch && *opcode == 4),
                "Touch cancellation was not forwarded"
            );
        }

        #[test]
        fn host_focus_loss_cancels_framed_resize_without_touch_up() {
            let mut fixture = Fixture::new();
            fixture.start_touch_resize();
            fixture.state.cancel_external_input();
            fixture.finish_and_commit((210, 130));
            assert!(fixture.state.active_touch_positions().is_empty());
            assert_eq!(fixture.events.iter().filter(|(object, opcode, _)|
                *object == fixture.touch && *opcode == 4).count(), 1);
            assert!(!fixture.events.iter().any(|(object, opcode, _)|
                *object == fixture.touch && *opcode == 1), "Cancellation synthesized a successful touch-up");
        }

        #[test]
        fn host_focus_loss_does_not_click_a_touched_close_button() {
            let mut fixture = Fixture::new();
            let window = fixture.window();
            window.set_ssd(true);
            window.decoration_state().header_bar.redraw(200, &fixture.state.flacy.config.visual);
            let location = fixture.state.space.element_location(&window).unwrap();
            let point = Point::from((188.0, 16.0));
            let (target, origin) = window.surface_under(point, smithay::desktop::WindowSurfaceType::ALL).unwrap();
            fixture.state.dispatch_touch_down(Some((target, location.to_f64() + origin.to_f64())), &DownEvent {
                slot: TouchSlot::from(Some(0)), location: location.to_f64() + point,
                serial: SERIAL_COUNTER.next_serial(), time: InputTime::now(),
            });
            fixture.state.seat.get_touch().unwrap().frame(&mut fixture.state);
            fixture.state.cancel_external_input();
            fixture.roundtrip();
            assert!(!fixture.events.iter().any(|(object, opcode, _)|
                *object == fixture.top && *opcode == 1), "Host focus loss clicked the SSD close button");
            assert!(fixture.state.active_touch_positions().is_empty());
        }

        #[test]
        fn repeated_resize_request_keeps_the_original_grab_active() {
            let mut fixture = Fixture::new();
            let serial = fixture.start_touch_resize();
            fixture.request(fixture.top, 6, &[fixture.seat, u32::from(serial), 5]);
            fixture.roundtrip();
            assert!(matches!(fixture.resize_state(), ResizeState::Resizing(_)),
                "Replacing a resize grab finalized its successor prematurely");
            let touch = fixture.state.seat.get_touch().unwrap();
            fixture.state.dispatch_touch_up(&UpEvent {
                slot: TouchSlot::from(Some(0)), serial: SERIAL_COUNTER.next_serial(), time: InputTime::now(),
            });
            touch.frame(&mut fixture.state);
            fixture.finish_and_commit((210, 130));
        }

        #[test]
        fn removing_resize_target_discards_the_old_anchor() {
            let mut fixture = Fixture::new();
            fixture.start_touch_resize();
            let window = fixture.window();
            fixture.state.space.unmap_elem(&window);
            fixture
                .state
                .seat
                .get_touch()
                .unwrap()
                .unset_grab(&mut fixture.state);
            assert_eq!(fixture.resize_state(), ResizeState::NotResizing);
            assert!(
                !window
                    .0
                    .toplevel()
                    .unwrap()
                    .with_pending_state(|state| state
                        .states
                        .contains(xdg_toplevel::State::Resizing))
            );
        }

        #[test]
        fn forced_pointer_resize_unset_finishes_configure() {
            let mut fixture = Fixture::new();
            let window = fixture.window();
            let location = fixture.state.space.element_location(&window).unwrap();
            let resize = ResizeData {
                edges: ResizeEdge::TOP_LEFT,
                initial_window_location: location,
                initial_window_size: window.0.geometry().size,
            };
            with_states(&window.wl_surface().unwrap(), |states| {
                states
                    .data_map
                    .get::<RefCell<SurfaceData>>()
                    .unwrap()
                    .borrow_mut()
                    .resize_state = ResizeState::Resizing(resize)
            });
            let pointer = fixture.state.pointer.clone();
            pointer.set_grab(
                &mut fixture.state,
                PointerResizeSurfaceGrab {
                    start_data: PointerGrabStartData {
                        focus: None,
                        button: 0x110,
                        location: location.to_f64(),
                    },
                    window,
                    edges: resize.edges,
                    initial_window_location: resize.initial_window_location,
                    initial_window_size: resize.initial_window_size,
                    last_window_size: (220, 140).into(),
                },
                SERIAL_COUNTER.next_serial(),
                smithay::input::pointer::Focus::Keep,
            );
            pointer.unset_grab(
                &mut fixture.state,
                SERIAL_COUNTER.next_serial(),
                InputTime::now(),
            );
            fixture.finish_and_commit((220, 140));
        }
    }

    #[test]
    fn final_resize_commit_stays_anchored_after_pointer_release() {
        let resize = ResizeData {
            edges: ResizeEdge::TOP_LEFT,
            initial_window_location: (100, 200).into(),
            initial_window_size: (800, 600).into(),
        };
        let mut state = ResizeState::WaitingForFinalAck(resize, Serial::from(10));
        assert_eq!(
            state.committed_location((100, 200).into(), (900, 650).into(), 0.5),
            Some((50, 175).into()),
        );
        assert!(matches!(state, ResizeState::WaitingForFinalAck(_, _)));
        state = ResizeState::WaitingForCommit(resize);
        assert_eq!(
            state.committed_location((50, 175).into(), (1000, 700).into(), 0.5),
            Some((0, 150).into()),
        );
        assert_eq!(state, ResizeState::NotResizing);
        assert_eq!(
            state.committed_location((0, 150).into(), (1100, 800).into(), 0.5),
            None
        );
    }

    #[test]
    fn resized_top_left_preserves_opposite_screen_corner_at_any_zoom() {
        let resize = ResizeData {
            edges: ResizeEdge::TOP_LEFT,
            initial_window_location: (100, 200).into(),
            initial_window_size: (800, 600).into(),
        };
        let size: Size<i32, Logical> = (1000, 700).into();
        for zoom in [0.25, 0.5, 1.0, 2.0, 8.0] {
            let location = resize.anchored_location((100, 200).into(), size, zoom);
            assert_eq!(
                f64::from(location.x) + f64::from(size.w) * zoom,
                100.0 + 800.0 * zoom,
            );
            assert_eq!(
                f64::from(location.y) + f64::from(size.h) * zoom,
                200.0 + 600.0 * zoom,
            );
        }
    }

    #[test]
    fn resize_only_moves_the_grabbed_top_or_left_axis() {
        let mut resize = ResizeData {
            edges: ResizeEdge::LEFT,
            initial_window_location: (100, 200).into(),
            initial_window_size: (800, 600).into(),
        };
        assert_eq!(
            resize.anchored_location((110, 220).into(), (1000, 700).into(), 0.5),
            (0, 220).into(),
        );
        resize.edges = ResizeEdge::TOP;
        assert_eq!(
            resize.anchored_location((110, 220).into(), (1000, 700).into(), 0.5),
            (110, 150).into(),
        );
        resize.edges = ResizeEdge::BOTTOM_RIGHT;
        assert_eq!(
            resize.anchored_location((110, 220).into(), (1000, 700).into(), 0.5),
            (110, 220).into(),
        );
    }
}
