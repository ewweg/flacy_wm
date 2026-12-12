//! wlroots and ext-image-copy capture. Readback is performed only on capture requests.
use crate::{AnvilState, shell::WindowElement, state::Backend};
use anyhow::{Context, Result, ensure};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, ExportMem, Offscreen,
            damage::OutputDamageTracker,
            element::{AsRenderElements, memory::MemoryRenderBuffer},
            gles::{GlesRenderer, GlesTexture},
        },
    },
    desktop::{Space, space::SurfaceTree},
    output::{Output, WeakOutput},
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            protocol::{wl_buffer::WlBuffer, wl_shm},
        },
    },
    utils::{Buffer, IsAlive, Rectangle, Size, Transform},
    wayland::{
        image_copy_capture::{CaptureFailureReason, Frame, FrameRef},
        shm::{BufferData, with_buffer_contents, with_buffer_contents_mut},
    },
};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Debug)]
pub struct FrameData {
    output: Option<WeakOutput>,
    manager: Arc<ManagerData>,
    region: Rectangle<i32, Buffer>,
    used: AtomicBool,
    cursor: bool,
}

type CaptureKey = (WeakOutput, bool, [i32; 4]);
type CaptureOutcome = Option<std::result::Result<(), CaptureFailureReason>>;

#[derive(Debug, Default)]
pub struct ManagerData {
    completed: Mutex<HashMap<CaptureKey, u64>>,
}

#[derive(Debug)]
enum Target {
    Wlr {
        frame: ZwlrScreencopyFrameV1,
        with_damage: bool,
        manager: Arc<ManagerData>,
    },
    Ext(Frame),
}
#[derive(Debug)]
struct Request {
    target: Target,
    cursor: bool,
    buffer: WlBuffer,
    region: Rectangle<i32, Buffer>,
}
#[derive(Debug)]
struct CaptureBuffer {
    texture: GlesTexture,
    damage: OutputDamageTracker,
    size: smithay::utils::Size<i32, Buffer>,
    scale: f64,
    initialized: bool,
    revision: u64,
}

#[derive(Debug, Default)]
struct OutputCapture {
    pending: Vec<Request>,
    buffers: [Option<CaptureBuffer>; 2],
    revision: u64,
    cursor: Option<MemoryRenderBuffer>,
}

impl Target {
    fn active(&self) -> bool {
        match self {
            Self::Wlr { frame, .. } => frame.is_alive(),
            Self::Ext(frame) => !frame.has_failed(),
        }
    }

    fn fail(self, reason: CaptureFailureReason) {
        match self {
            Self::Wlr { frame, .. } if frame.is_alive() => frame.failed(),
            Self::Wlr { .. } => (),
            Self::Ext(frame) => frame.fail(reason),
        }
    }
}

/// Complete pending requests before removing an output from the desktop.
pub fn stop_output(output: &Output) {
    if let Some(data) = output.user_data().get::<RefCell<OutputCapture>>() {
        let mut data = data.borrow_mut();
        for request in data.pending.drain(..) {
            request.target.fail(CaptureFailureReason::Stopped);
        }
        data.buffers = [None, None];
    }
}

pub fn abort_frame(output: &Output, frame: &FrameRef) {
    if let Some(data) = output.user_data().get::<RefCell<OutputCapture>>() {
        data.borrow_mut()
            .pending
            .retain(|request| !matches!(&request.target, Target::Ext(pending) if pending == frame));
    }
}

fn capture_region(
    bounds: Rectangle<i32, Buffer>,
    requested: Option<[i32; 4]>,
    scale: f64,
) -> Option<Rectangle<i32, Buffer>> {
    let Some([x, y, width, height]) = requested else {
        return Some(bounds);
    };
    if width <= 0 || height <= 0 {
        return None;
    }
    // Intersect in floating point before converting: client-provided x + width
    // may overflow i32 even though the visible intersection fits the output.
    let requested = Rectangle::<f64, smithay::utils::Logical>::new(
        (f64::from(x), f64::from(y)).into(),
        (f64::from(width), f64::from(height)).into(),
    );
    requested
        .to_buffer(scale, Transform::Normal, &requested.size)
        .intersection(bounds.to_f64())
        .and_then(|r| r.to_i32_round().intersection(bounds))
        .filter(|r| !r.is_empty())
}

pub fn init<B: Backend + 'static>(display: &DisplayHandle) {
    display.create_global::<AnvilState<B>, ZwlrScreencopyManagerV1, _>(3, ());
}

fn queue(output: &Output, request: Request) {
    output
        .user_data()
        .insert_if_missing(|| RefCell::new(OutputCapture::default()));
    output
        .user_data()
        .get::<RefCell<OutputCapture>>()
        .unwrap()
        .borrow_mut()
        .pending
        .push(request);
}

pub fn queue_ext(output: &Output, frame: Frame, cursor: bool) {
    let Some(mode) = output.current_mode() else {
        frame.fail(CaptureFailureReason::Stopped);
        return;
    };
    let region = Rectangle::from_size(
        output
            .current_transform()
            .transform_size(mode.size)
            .to_logical(1)
            .to_buffer(1, Transform::Normal),
    );
    queue(
        output,
        Request {
            buffer: frame.buffer(),
            target: Target::Ext(frame),
            cursor,
            region,
        },
    );
}

impl<B: Backend> GlobalDispatch<ZwlrScreencopyManagerV1, (), AnvilState<B>> for AnvilState<B> {
    fn bind(
        _state: &mut Self,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        data.init(resource, Arc::new(ManagerData::default()));
    }
}

impl<B: Backend> Dispatch<ZwlrScreencopyManagerV1, Arc<ManagerData>, AnvilState<B>>
    for AnvilState<B>
{
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        manager: &Arc<ManagerData>,
        _display: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        let (frame, output, region, cursor) = match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                frame,
                output,
                overlay_cursor,
            } => (frame, output, None, overlay_cursor != 0),
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                frame,
                output,
                x,
                y,
                width,
                height,
                overlay_cursor,
            } => (
                frame,
                output,
                Some([x, y, width, height]),
                overlay_cursor != 0,
            ),
            _ => return,
        };
        let output = Output::from_resource(&output)
            .filter(|output| state.space.outputs().any(|mapped| mapped == output));
        let bounds = output.as_ref().and_then(|o| {
            o.current_mode().map(|mode| {
                Rectangle::from_size(
                    o.current_transform()
                        .transform_size(mode.size)
                        .to_logical(1)
                        .to_buffer(1, Transform::Normal),
                )
            })
        });
        let region = bounds.and_then(|bounds| {
            capture_region(
                bounds,
                region,
                output.as_ref().unwrap().current_scale().fractional_scale(),
            )
        });
        let frame = init.init(
            frame,
            FrameData {
                output: output.map(|output| output.downgrade()),
                manager: manager.clone(),
                region: region.unwrap_or_default(),
                used: AtomicBool::new(false),
                cursor,
            },
        );
        if let Some(region) = region.filter(|r| !r.is_empty()) {
            frame.buffer(
                wl_shm::Format::Xrgb8888,
                region.size.w as u32,
                region.size.h as u32,
                (region.size.w * 4) as u32,
            );
            if frame.version() >= 3 {
                frame.buffer_done();
            }
        } else {
            frame.failed();
        }
    }
}

impl<B: Backend> Dispatch<ZwlrScreencopyFrameV1, FrameData, AnvilState<B>> for AnvilState<B> {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &FrameData,
        _display: &DisplayHandle,
        _init: &mut DataInit<'_, Self>,
    ) {
        let (buffer, with_damage) = match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => (buffer, false),
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        if data.used.swap(true, Ordering::SeqCst) {
            resource.post_error(
                zwlr_screencopy_frame_v1::Error::AlreadyUsed,
                "frame already copied",
            );
            return;
        }
        let Some(output) = data
            .output
            .as_ref()
            .and_then(WeakOutput::upgrade)
            .filter(|output| state.space.outputs().any(|mapped| mapped == output))
        else {
            resource.failed();
            return;
        };
        let valid = with_buffer_contents(&buffer, |_, _, b| {
            !data.region.is_empty()
                && b.width == data.region.size.w
                && b.height == data.region.size.h
                && b.stride == b.width * 4
                && b.format == wl_shm::Format::Xrgb8888
        })
        .unwrap_or(false);
        if !valid {
            resource.post_error(
                zwlr_screencopy_frame_v1::Error::InvalidBuffer,
                "expected the advertised XRGB8888 SHM buffer",
            );
            return;
        }
        queue(
            &output,
            Request {
                target: Target::Wlr {
                    frame: resource.clone(),
                    with_damage,
                    manager: data.manager.clone(),
                },
                cursor: data.cursor,
                buffer,
                region: data.region,
            },
        );
    }

    fn destroyed(
        _state: &mut Self,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &ZwlrScreencopyFrameV1,
        data: &FrameData,
    ) {
        if let Some(output) = data.output.as_ref().and_then(WeakOutput::upgrade)
            && let Some(capture) = output.user_data().get::<RefCell<OutputCapture>>()
        {
            capture.borrow_mut().pending.retain(|request| {
                !matches!(&request.target, Target::Wlr { frame, .. } if frame == resource)
            });
        }
    }
}

pub fn render_pending(
    renderer: &mut GlesRenderer,
    space: &Space<WindowElement>,
    output: &Output,
    time: Duration,
    cursor_position: smithay::utils::Point<f64, smithay::utils::Logical>,
    cursor_status: &smithay::input::pointer::CursorImageStatus,
    dnd_icon: Option<&crate::state::DndIcon>,
) {
    let Some(data) = output.user_data().get::<RefCell<OutputCapture>>() else {
        return;
    };
    let mut data = data.borrow_mut();
    if data.pending.is_empty() {
        return;
    }
    let mut requests = std::mem::take(&mut data.pending);
    requests.retain(|request| request.target.active());
    for paint_cursor in [false, true] {
        let (selected, remaining): (Vec<_>, Vec<_>) =
            requests.into_iter().partition(|r| r.cursor == paint_cursor);
        requests = remaining;
        if selected.is_empty() {
            continue;
        }
        let slot = usize::from(paint_cursor);
        let mut revision = data.revision;
        let render = (|| -> Result<Vec<CaptureOutcome>> {
            let mode = output.current_mode().context("output disconnected")?;
            let size = output.current_transform().transform_size(mode.size);
            let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
            let scale = output.current_scale().fractional_scale();
            let mut elements = if paint_cursor {
                let cursor = data.cursor.get_or_insert_with(|| {
                    MemoryRenderBuffer::from_slice(
                        include_bytes!("../resources/cursor.rgba"),
                        Fourcc::Abgr8888,
                        (64, 64),
                        1,
                        Transform::Normal,
                        None,
                    )
                });
                capture_cursor(
                    renderer,
                    space,
                    output,
                    cursor_position,
                    cursor_status,
                    cursor,
                )
            } else {
                Vec::new()
            };
            // The drag image is part of the scene, independently of whether
            // the capture session asks us to paint the pointer cursor.
            if let Some(icon) = dnd_icon.filter(|icon| icon.surface.alive())
                && let Some(geometry) = space.output_geometry(output)
            {
                let position = (cursor_position - geometry.loc.to_f64() + icon.offset.to_f64())
                    .to_physical(scale)
                    .to_i32_round();
                elements.extend(AsRenderElements::<GlesRenderer>::render_elements(
                    &SurfaceTree::from_surface(&icon.surface),
                    renderer,
                    position,
                    scale.into(),
                    1.0,
                ));
            }
            if data.buffers[slot]
                .as_ref()
                .is_none_or(|buffer| buffer.size != buffer_size || buffer.scale != scale)
            {
                data.buffers[slot] = Some(CaptureBuffer {
                    texture: renderer.create_buffer(Fourcc::Argb8888, buffer_size)?,
                    damage: OutputDamageTracker::new(size, scale, Transform::Normal),
                    size: buffer_size,
                    scale,
                    initialized: false,
                    revision: 0,
                });
            }
            let capture = data.buffers[slot].as_mut().unwrap();
            let mut framebuffer = renderer.bind(&mut capture.texture)?;
            let result = crate::render::render_output(
                output,
                space,
                elements,
                renderer,
                &mut framebuffer,
                &mut capture.damage,
                usize::from(capture.initialized),
                false,
            )?;
            if !capture.initialized || result.damage.is_some_and(|damage| !damage.is_empty()) {
                revision = revision.wrapping_add(1);
                capture.revision = revision;
            }
            capture.initialized = true;
            let bounds = Rectangle::from_size(buffer_size);
            let mut outcomes = Vec::with_capacity(selected.len());
            for request in &selected {
                if !request.buffer.is_alive()
                    || !bounds.contains_rect(request.region)
                    || (matches!(&request.target, Target::Ext(_)) && request.region != bounds)
                {
                    outcomes.push(Some(Err(CaptureFailureReason::BufferConstraints)));
                    continue;
                }
                let constraints = with_buffer_contents(&request.buffer, |_, len, buffer| {
                    validate_capture_buffer(buffer, len, request.region.size)
                })
                .unwrap_or(Err(CaptureFailureReason::BufferConstraints));
                if let Err(reason) = constraints {
                    outcomes.push(Some(Err(reason)));
                    continue;
                }
                let key = capture_key(output, request);
                if let Target::Wlr {
                    with_damage: true,
                    manager,
                    ..
                } = &request.target
                    && manager.completed.lock().unwrap().get(&key) == Some(&capture.revision)
                {
                    outcomes.push(None);
                    continue;
                }
                let copied = (|| -> Result<()> {
                    ensure!(request.buffer.is_alive(), "capture buffer was destroyed");
                    ensure!(
                        bounds.contains_rect(request.region),
                        "output changed capture size"
                    );
                    let mapping = renderer.copy_framebuffer(
                        &framebuffer,
                        request.region,
                        Fourcc::Argb8888,
                    )?;
                    // Transform::Normal renders texture row zero at logical y=0.
                    let bytes = renderer.map_texture(&mapping)?;
                    let row_bytes = request.region.size.w as usize * 4;
                    let height = request.region.size.h as usize;
                    ensure!(bytes.len() >= row_bytes * height, "short GPU readback");
                    with_buffer_contents_mut(&request.buffer, |ptr, len, buffer| -> Result<()> {
                        ensure!(
                            validate_capture_buffer(buffer, len, request.region.size).is_ok(),
                            "capture buffer constraints changed"
                        );
                        let stride = buffer.stride as usize;
                        let offset = buffer.offset as usize;
                        for row in 0..height {
                            // Never create Rust references into client-owned SHM, which the
                            // client may concurrently modify. Smithay guards the mapping.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    bytes.as_ptr().add(row * row_bytes),
                                    ptr.add(offset + row * stride),
                                    row_bytes,
                                );
                            }
                        }
                        Ok(())
                    })??;
                    if let Target::Wlr { manager, .. } = &request.target {
                        let mut completed = manager.completed.lock().unwrap();
                        completed.retain(|(output, _, _), _| output.is_alive());
                        completed.insert(key, capture.revision);
                    }
                    Ok(())
                })();
                if let Err(error) = &copied {
                    tracing::warn!(%error, "capture buffer copy failed");
                }
                outcomes.push(Some(copied.map_err(|_| CaptureFailureReason::Unknown)));
            }
            Ok(outcomes)
        })();
        data.revision = revision;
        let outcomes = match render {
            Ok(outcomes) => outcomes,
            Err(error) => {
                tracing::warn!(%error, "screen capture render failed");
                data.buffers[slot] = None;
                vec![Some(Err(CaptureFailureReason::Unknown)); selected.len()]
            }
        };
        for (request, outcome) in selected.into_iter().zip(outcomes) {
            let Some(result) = outcome else {
                data.pending.push(request);
                continue;
            };
            if let Err(reason) = result {
                request.target.fail(reason);
                continue;
            }
            match request.target {
                Target::Wlr {
                    frame, with_damage, ..
                } => {
                    frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                    if with_damage {
                        frame.damage(
                            0,
                            0,
                            request.region.size.w as u32,
                            request.region.size.h as u32,
                        );
                    }
                    frame.ready(
                        (time.as_secs() >> 32) as u32,
                        time.as_secs() as u32,
                        time.subsec_nanos(),
                    );
                }
                Target::Ext(frame) => frame.success(
                    Transform::Normal,
                    Some(vec![Rectangle::from_size(request.region.size)]),
                    time,
                ),
            }
        }
    }
}

fn validate_capture_buffer(
    buffer: BufferData,
    len: usize,
    size: Size<i32, Buffer>,
) -> std::result::Result<(), CaptureFailureReason> {
    let valid = buffer.width == size.w
        && buffer.height == size.h
        && size.w > 0
        && size.h > 0
        && i64::from(buffer.stride) >= i64::from(size.w) * 4
        && buffer.offset >= 0
        && matches!(buffer.format, wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888)
        && (size.h as usize)
            .checked_mul(buffer.stride as usize)
            .and_then(|length| (buffer.offset as usize).checked_add(length))
            .is_some_and(|end| end <= len);
    if valid {
        Ok(())
    } else {
        Err(CaptureFailureReason::BufferConstraints)
    }
}

fn capture_key(output: &Output, request: &Request) -> CaptureKey {
    let region = request.region;
    (
        output.downgrade(),
        request.cursor,
        [region.loc.x, region.loc.y, region.size.w, region.size.h],
    )
}

fn capture_cursor(
    renderer: &mut GlesRenderer,
    space: &Space<WindowElement>,
    output: &Output,
    position: smithay::utils::Point<f64, smithay::utils::Logical>,
    status: &smithay::input::pointer::CursorImageStatus,
    cursor: &MemoryRenderBuffer,
) -> Vec<crate::render::CustomRenderElements<GlesRenderer>> {
    use smithay::backend::renderer::element::AsRenderElements;
    use smithay::input::pointer::{CursorImageAttributes, CursorImageStatus};
    use smithay::utils::Point;
    use smithay::wayland::compositor::with_states;
    let Some(geometry) = space.output_geometry(output) else {
        return Vec::new();
    };
    if !geometry.to_f64().contains(position) {
        return Vec::new();
    }
    let mut pointer = crate::drawing::PointerElement::default();
    pointer.set_status(status.clone());
    let hotspot = if let CursorImageStatus::Surface(surface) = status {
        with_states(surface, |states| {
            states
                .data_map
                .get::<std::sync::Mutex<CursorImageAttributes>>()
                .map(|a| a.lock().unwrap().hotspot)
                .unwrap_or_default()
        })
    } else {
        pointer.set_buffer(cursor.clone());
        Point::from((1, 1))
    };
    let scale = output.current_scale().fractional_scale();
    pointer.render_elements(
        renderer,
        (position - geometry.loc.to_f64() - hotspot.to_f64())
            .to_physical(scale)
            .to_i32_round(),
        scale.into(),
        1.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_capture_buffers_request_new_constraints() {
        let size = Size::from((640, 480));
        let buffer = BufferData {
            offset: 16,
            width: 640,
            height: 480,
            stride: 640 * 4 + 16,
            format: wl_shm::Format::Xrgb8888,
        };
        let len = buffer.offset as usize + buffer.stride as usize * buffer.height as usize;
        assert_eq!(validate_capture_buffer(buffer, len, size), Ok(()));
        for new_size in [(800, 600), (320, 240)] {
            assert_eq!(
                validate_capture_buffer(buffer, len, new_size.into()),
                Err(CaptureFailureReason::BufferConstraints)
            );
        }
        for invalid in [
            BufferData { format: wl_shm::Format::Abgr8888, ..buffer },
            BufferData { stride: 640 * 4 - 1, ..buffer },
            BufferData { offset: -1, ..buffer },
        ] {
            assert_eq!(
                validate_capture_buffer(invalid, len, size),
                Err(CaptureFailureReason::BufferConstraints)
            );
        }
        assert_eq!(
            validate_capture_buffer(buffer, len - 1, size),
            Err(CaptureFailureReason::BufferConstraints)
        );
    }

    #[test]
    fn region_clips_before_integer_conversion() {
        let bounds = Rectangle::from_size((1920, 1080).into());
        assert_eq!(
            capture_region(bounds, Some([-100, -50, 300, 200]), 2.0),
            Some(Rectangle::from_size((400, 300).into()))
        );
        assert_eq!(
            capture_region(bounds, Some([i32::MAX - 1, 0, i32::MAX, 100]), 2.0),
            None
        );
        assert_eq!(
            capture_region(bounds, Some([-1, -1, i32::MAX, i32::MAX]), 2.0),
            Some(bounds)
        );
    }

    #[test]
    fn fractional_capture_region_stays_inside_output() {
        let bounds = Rectangle::from_size((1920, 1080).into());
        let region = capture_region(bounds, Some([1, 1, 1280, 720]), 1.5).unwrap();
        assert!(bounds.contains_rect(region));
        assert_eq!(region.loc, (2, 2).into());
    }

    #[test]
    fn region_rejects_empty_and_negative_sizes() {
        let bounds = Rectangle::from_size((1280, 720).into());
        for [width, height] in [[0, 10], [10, 0], [-1, 10], [10, -1]] {
            assert_eq!(
                capture_region(bounds, Some([0, 0, width, height]), 1.0),
                None
            );
        }
    }
}
