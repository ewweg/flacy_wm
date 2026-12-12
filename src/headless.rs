//! A GPU-backed virtual output with its own seat and frame clock for background macros.
use crate::{
    AnvilState,
    state::{Backend, take_presentation_feedback, update_primary_scanout_output},
};
use anyhow::{Context, Result};
use smithay::{
    backend::{
        allocator::{Fourcc, dmabuf::Dmabuf},
        egl::{EGLContext, EGLDevice, EGLDisplay},
        renderer::{
            Bind, ImportDma, ImportMemWl, Offscreen,
            damage::OutputDamageTracker,
            gles::{GlesRenderer, GlesTexture},
        },
    },
    input::keyboard::LedState,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::EventLoop,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_server::{Display, protocol::wl_surface::WlSurface},
    },
    utils::Transform,
    wayland::{
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        presentation::Refresh,
    },
};
use std::{sync::atomic::Ordering, time::Duration};

pub struct HeadlessData {
    renderer: GlesRenderer,
    dmabuf: DmabufState,
}

impl Backend for HeadlessData {
    const HAS_RELATIVE_MOTION: bool = true;
    fn seat_name(&self) -> String {
        "flacy-virtual".into()
    }
    fn reset_buffers(&mut self, _: &Output) {}
    fn early_import(&mut self, _: &WlSurface) {}
    fn update_led_state(&mut self, _: LedState) {}
}

impl DmabufHandler for AnvilState<HeadlessData> {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.backend_data.dmabuf
    }
    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self
            .backend_data
            .renderer
            .import_dmabuf(&dmabuf, None)
            .is_ok()
        {
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

pub fn run() -> Result<()> {
    let mut event_loop = EventLoop::try_new()?;
    let display = Display::new()?;
    let mut display_handle = display.handle();
    let device = EGLDevice::enumerate()?
        .find(|d| d.render_device_path().is_ok())
        .context("no EGL render device available")?;
    let render_node = device
        .try_get_render_node()?
        .context("no DRM render node")?;
    // EGLDevice owns a valid display handle and the renderer lives on this thread.
    let egl_display = unsafe { EGLDisplay::new(device)? };
    let context = EGLContext::new(&egl_display)?;
    let renderer = unsafe { GlesRenderer::new(context)? };
    let feedback =
        DmabufFeedbackBuilder::new(render_node.dev_id(), renderer.dmabuf_formats()).build()?;
    let mut dmabuf = DmabufState::new();
    dmabuf.create_global_with_default_feedback::<AnvilState<HeadlessData>>(
        &display_handle,
        &feedback,
    );
    let mut state = AnvilState::init(
        display,
        event_loop.handle(),
        HeadlessData { renderer, dmabuf },
        true,
    );
    state
        .shm_state
        .update_formats(state.backend_data.renderer.shm_formats());
    let virtual_output = &state.flacy.config.headless;
    let mode = Mode {
        size: (virtual_output.width, virtual_output.height).into(),
        refresh: virtual_output.refresh * 1000,
    };
    let interval = Duration::from_secs_f64(1.0 / f64::from(virtual_output.refresh));
    let output = Output::new(
        "FLACY-VIRTUAL-1".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Flacy".into(),
            model: "Virtual output".into(),
            serial_number: "1".into(),
        },
    );
    output.create_global::<AnvilState<HeadlessData>>(&display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.space.map_output(&output, (0, 0));
    let mut texture: GlesTexture = state.backend_data.renderer.create_buffer(
        Fourcc::Argb8888,
        mode.size.to_logical(1).to_buffer(1, Transform::Normal),
    )?;
    let mut damage = OutputDamageTracker::from_output(&output);
    #[cfg(feature = "xwayland")]
    state.start_xwayland();
    state.start_flacy()?;
    tracing::info!("Virtual compositor running with an independent input seat");
    let mut next_frame = std::time::Instant::now();
    let mut sequence = 0u64;
    while state.running.load(Ordering::SeqCst) {
        event_loop.dispatch(
            Some(next_frame.saturating_duration_since(std::time::Instant::now())),
            &mut state,
        )?;
        if std::time::Instant::now() < next_frame {
            display_handle.flush_clients()?;
            continue;
        }
        next_frame = std::time::Instant::now() + interval;
        sequence = sequence.wrapping_add(1);
        state.flacy_tick();
        let now = state.clock.now();
        state.pre_repaint(&output, now);
        let renderer = &mut state.backend_data.renderer;
        crate::capture::render_pending(
            renderer,
            &state.space,
            &output,
            now.into(),
            state.pointer.current_location(),
            &state.cursor_status,
            state.dnd_icon.as_ref(),
        );
        let mut framebuffer = renderer.bind(&mut texture)?;
        let result = crate::render::render_output(
            &output,
            &state.space,
            Vec::new(),
            renderer,
            &mut framebuffer,
            &mut damage,
            1,
            false,
        )?;
        let rendered = result.damage.is_some();
        let states = result.states;
        drop(framebuffer);
        update_primary_scanout_output(
            &state.space,
            &output,
            &state.dnd_icon,
            &state.cursor_status,
            &states,
        );
        if rendered {
            take_presentation_feedback(&output, &state.space, &states).presented(
                now,
                Refresh::fixed(interval),
                sequence,
                wp_presentation_feedback::Kind::empty(),
            );
        }
        state.post_repaint(&output, now, None, &states);
        state.space.refresh();
        state.popups.cleanup();
        display_handle.flush_clients()?;
    }
    Ok(())
}
