use crate::{
    config::Visual,
    shell::{WindowElement, WindowPrimitive},
};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, BlitFrame, Frame, FrameContext, ImportAll, ImportMem, Offscreen, Renderer,
            Texture, TextureFilter,
            element::{
                Element, Id, Kind, RenderElement, UnderlyingStorage,
                solid::{SolidColorBuffer, SolidColorRenderElement},
                surface::{WaylandSurfaceRenderElement, WaylandSurfaceTexture},
            },
            gles::{
                GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture,
                Uniform, UniformName, UniformType, element::PixelShaderElement,
            },
            utils::{CommitCounter, DamageSet, OpaqueRegions},
        },
    },
    utils::{
        Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap,
    },
};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

pub type SharedEffects = Rc<RefCell<Effects>>;

pub trait EffectsRenderer: Renderer + ImportAll + ImportMem {
    fn gles(&mut self) -> &mut GlesRenderer;
    fn gles_frame<'a, 'f, 'b>(frame: &'a mut Self::Frame<'f, 'b>) -> &'a mut GlesFrame<'f, 'b>
    where
        'b: 'f,
        Self: 'f;
    fn effect_error(error: GlesError) -> Self::Error;
}

impl EffectsRenderer for GlesRenderer {
    fn gles(&mut self) -> &mut GlesRenderer {
        self
    }
    fn gles_frame<'a, 'f, 'b>(frame: &'a mut Self::Frame<'f, 'b>) -> &'a mut GlesFrame<'f, 'b>
    where
        'b: 'f,
        Self: 'f,
    {
        frame
    }
    fn effect_error(error: GlesError) -> Self::Error {
        error
    }
}

#[cfg(feature = "udev")]
impl EffectsRenderer for crate::udev::UdevRenderer<'_> {
    fn gles(&mut self) -> &mut GlesRenderer {
        self.as_mut()
    }
    fn gles_frame<'a, 'f, 'b>(frame: &'a mut Self::Frame<'f, 'b>) -> &'a mut GlesFrame<'f, 'b>
    where
        'b: 'f,
        Self: 'f,
    {
        frame.as_mut()
    }
    fn effect_error(error: GlesError) -> Self::Error {
        error.into()
    }
}

#[derive(Debug)]
pub struct Effects {
    pub visual: Visual,
    pub revision: u64,
    pub generation: u64,
    pub time: f32,
    pub event: f32,
    pub progress: f32,
    pub zoom: f32,
    pub error: Option<String>,
    programs: HashMap<(usize, String), Programs>,
    active_programs: HashMap<usize, Programs>,
    next_program_id: u64,
}

#[derive(Debug, Clone)]
struct Programs {
    revision: u64,
    id: u64,
    error: Option<String>,
    surface: GlesTexProgram,
    pointwise_rounding: bool,
    glass: Option<GlesTexProgram>,
    background: Option<GlesPixelProgram>,
    overlay: Option<GlesPixelProgram>,
}

impl Effects {
    pub fn new(visual: Visual) -> Self {
        Self {
            visual,
            revision: 1,
            generation: 1,
            time: 0.0,
            event: 0.0,
            progress: 1.0,
            zoom: 1.0,
            error: None,
            programs: HashMap::new(),
            active_programs: HashMap::new(),
            next_program_id: 1,
        }
    }

    fn programs(&mut self, renderer: &mut GlesRenderer) -> Option<Programs> {
        let event_name = [
            "",
            "open",
            "close",
            "focus",
            "move",
            "zoom",
            "attach",
            "detach",
            "theme",
            "fullscreen",
        ]
        .get(self.event as usize)
        .copied()
        .unwrap_or("");
        let shader = self
            .visual
            .event_shaders
            .get(event_name)
            .filter(|_| self.progress < 1.0)
            .or(self.visual.shader.as_ref());
        let selector = shader
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let key = (
            renderer.egl_context().get_context_handle() as usize,
            selector.clone(),
        );
        if let Some(programs) = self
            .programs
            .get(&key)
            .filter(|p| p.revision == self.generation)
            .cloned()
        {
            // Diagnostics belong to the selected shader. Compiling a temporary
            // event shader must not erase a failure in the normal program.
            self.error = programs.error.clone();
            self.active_programs.insert(key.0, programs.clone());
            return Some(programs);
        }
        let program_id = self.next_program_id;
        self.next_program_id = self.next_program_id.wrapping_add(1);
        let compile = (|| -> anyhow::Result<Programs> {
            let source = match shader.and_then(|p| p.to_str()) {
                Some("builtin:neon") => include_str!("../shaders/neon.frag").to_owned(),
                Some("builtin:glass") | None => include_str!("../shaders/rounded.frag").to_owned(),
                Some(path) => std::fs::read_to_string(path)?,
            };
            let uniforms = uniform_names();
            let surface = renderer.compile_custom_texture_shader(source, &uniforms)?;
            let glass = if self
                .visual
                .shader
                .as_ref()
                .is_some_and(|s| s == "builtin:glass")
            {
                Some(renderer.compile_custom_texture_shader(
                    include_str!("../shaders/glass.frag"),
                    &uniforms,
                )?)
            } else {
                None
            };
            let background = self
                .visual
                .background_shader
                .as_ref()
                .map(|path| compile_pixel(renderer, path, &uniforms))
                .transpose()?;
            let overlay = self
                .visual
                .overlay_shader
                .as_ref()
                .map(|path| compile_pixel(renderer, path, &uniforms))
                .transpose()?;
            Ok(Programs {
                revision: self.generation,
                id: program_id,
                error: None,
                surface,
                pointwise_rounding: matches!(
                    shader.and_then(|p| p.to_str()),
                    None | Some("builtin:glass")
                ),
                glass,
                background,
                overlay,
            })
        })();
        match compile {
            Ok(programs) => {
                self.error = None;
                self.active_programs.insert(key.0, programs.clone());
                self.programs.insert(key, programs.clone());
                Some(programs)
            }
            Err(error) => {
                self.error = Some(error.to_string());
                tracing::error!(%error, "shader rejected, keeping the previous program");
                let previous = self
                    .programs
                    .get(&key)
                    .or_else(|| self.active_programs.get(&key.0))
                    .cloned();
                let mut programs = previous.or_else(|| {
                    renderer
                        .compile_custom_texture_shader(
                            include_str!("../shaders/rounded.frag"),
                            &uniform_names(),
                        )
                        .ok()
                        .map(|surface| Programs {
                            revision: self.generation,
                            id: program_id,
                            error: None,
                            surface,
                            pointwise_rounding: true,
                            glass: None,
                            background: None,
                            overlay: None,
                        })
                })?;
                programs.revision = self.generation;
                programs.id = program_id;
                programs.error = self.error.clone();
                self.active_programs.insert(key.0, programs.clone());
                self.programs.insert(key, programs.clone());
                Some(programs)
            }
        }
    }

    fn uniform_revision(&self) -> (u64, u64) {
        (
            self.revision,
            if self.visual.animated || self.progress < 1.0 {
                (self.time * 120.0) as u64
            } else {
                0
            },
        )
    }

    fn uniforms(&self, size: [f32; 2]) -> Vec<Uniform<'static>> {
        vec![
            Uniform::new("u_size", size),
            Uniform::new("u_radius", self.visual.radius),
            Uniform::new("u_time", self.time),
            Uniform::new("u_event", self.event),
            Uniform::new("u_progress", self.progress),
            Uniform::new("u_zoom", self.zoom),
        ]
    }
}

fn uniform_names() -> Vec<UniformName<'static>> {
    [
        ("u_size", UniformType::_2f),
        ("u_radius", UniformType::_1f),
        ("u_time", UniformType::_1f),
        ("u_event", UniformType::_1f),
        ("u_progress", UniformType::_1f),
        ("u_zoom", UniformType::_1f),
        ("u_capture_size", UniformType::_2f),
        ("u_capture_offset", UniformType::_2f),
        ("u_capture_uv_x", UniformType::_3f),
        ("u_capture_uv_y", UniformType::_3f),
    ]
    .into_iter()
    .map(|(name, type_)| UniformName {
        name: name.into(),
        type_,
    })
    .collect()
}

fn compile_pixel(
    renderer: &mut GlesRenderer,
    path: &std::path::Path,
    uniforms: &[UniformName<'_>],
) -> anyhow::Result<GlesPixelProgram> {
    let source = match path.to_str() {
        Some("builtin:aurora") => include_str!("../shaders/aurora.frag").to_owned(),
        Some("builtin:ripple") => include_str!("../shaders/ripple.frag").to_owned(),
        _ => std::fs::read_to_string(path)?,
    };
    Ok(renderer.compile_custom_pixel_shader(source, uniforms)?)
}

#[derive(Debug, Clone)]
pub struct PixelEffect(PixelShaderElement);

impl Element for PixelEffect {
    fn id(&self) -> &Id {
        self.0.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.0.current_commit()
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.0.src()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.0.geometry(scale)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.0.opaque_regions(scale)
    }
}

impl<R: EffectsRenderer> RenderElement<R> for PixelEffect {
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        self.0
            .draw(R::gles_frame(frame), src, dst, damage, opaque, cache)
            .map_err(R::effect_error)
    }
}

#[derive(Debug, Default)]
struct OutputEffects {
    context: Option<usize>,
    size: Option<Size<i32, Logical>>,
    program: u64,
    revision: Option<(u64, u64)>,
    background: Option<PixelShaderElement>,
    overlay: Option<PixelShaderElement>,
}

pub fn output_effects<R: EffectsRenderer>(
    output: &smithay::output::Output,
    renderer: &mut R,
) -> (Option<PixelEffect>, Option<PixelEffect>) {
    let Some(shared) = output.user_data().get::<SharedEffects>() else {
        return (None, None);
    };
    let mut effects = shared.borrow_mut();
    if effects.visual.background_shader.is_none() && effects.visual.overlay_shader.is_none() {
        if effects.visual.shader.is_none() && effects.visual.event_shaders.is_empty() {
            // A preset without custom shaders has no stale compilation failure.
            effects.error = None;
        }
        return (None, None);
    }
    let context = renderer.gles().egl_context().get_context_handle() as usize;
    let Some(programs) = effects.programs(renderer.gles()) else {
        return (None, None);
    };
    let Some(mode) = output.current_mode() else {
        return (None, None);
    };
    let size = output
        .current_transform()
        .transform_size(mode.size)
        .to_f64()
        .to_logical(output.current_scale().fractional_scale())
        .to_i32_round();
    let area = Rectangle::from_size(size);
    let uniforms = effects.uniforms([size.w as f32, size.h as f32]);
    output
        .user_data()
        .insert_if_missing(|| RefCell::new(OutputEffects::default()));
    let mut state = output
        .user_data()
        .get::<RefCell<OutputEffects>>()
        .unwrap()
        .borrow_mut();
    if state.program != programs.id || state.context != Some(context) {
        state.context = Some(context);
        state.background = programs.background.map(|p| {
            PixelShaderElement::new(p, area, None, 1.0, uniforms.clone(), Kind::Unspecified)
        });
        state.overlay = programs.overlay.map(|p| {
            PixelShaderElement::new(p, area, None, 1.0, uniforms.clone(), Kind::Unspecified)
        });
        state.program = programs.id;
    }
    let revision = effects.uniform_revision();
    let changed = state.revision != Some(revision) || state.size != Some(size);
    state.size = Some(size);
    let OutputEffects {
        background,
        overlay,
        ..
    } = &mut *state;
    for element in [background, overlay].into_iter().flatten() {
        element.resize(area, None);
        if changed {
            element.update_uniforms(uniforms.clone());
        }
    }
    state.revision = Some(revision);
    (
        state.background.clone().map(PixelEffect),
        state.overlay.clone().map(PixelEffect),
    )
}

#[derive(Debug)]
pub struct SurfaceEffect<R: Renderer> {
    inner: WaylandSurfaceRenderElement<R>,
    program: GlesTexProgram,
    uniforms: Vec<Uniform<'static>>,
    radius: f32,
    size: Size<i32, Physical>,
    pointwise_rounding: bool,
    edge_margin: f32,
    damage: SurfaceDamage,
}

// Keep a small history of compositor commits alongside the client's damage
// commits. A uniform/program change damages the whole surface; a buffer-only
// change can retain its original damage for the built-in pointwise mask.
#[derive(Debug, Clone, Copy)]
struct SurfaceCommit {
    commit: CommitCounter,
    buffer: CommitCounter,
    effect: (u64, u64, u64),
}

#[derive(Debug, Default, Clone)]
struct SurfaceDamage {
    history: VecDeque<SurfaceCommit>,
}

impl SurfaceDamage {
    fn record(&mut self, buffer: CommitCounter, effect: (u64, u64, u64)) {
        if self
            .history
            .back()
            .is_some_and(|last| last.buffer == buffer && last.effect == effect)
        {
            return;
        }
        // Distinguish wrapped commits from native surface commits when effects
        // are enabled/disabled without a new client buffer.
        let mut commit = self
            .history
            .back()
            .map_or_else(|| (1usize << (usize::BITS - 1)).into(), |last| last.commit);
        commit.increment();
        self.history.push_back(SurfaceCommit {
            commit,
            buffer,
            effect,
        });
        if self.history.len() > 16 {
            self.history.pop_front();
        }
    }

    fn current(&self) -> CommitCounter {
        self.history.back().unwrap().commit
    }

    fn previous_buffer(&self, commit: Option<CommitCounter>) -> Option<CommitCounter> {
        let current = self.history.back()?;
        let old = self.history.iter().find(|old| Some(old.commit) == commit)?;
        (old.effect == current.effect).then_some(old.buffer)
    }
}

impl<R: Renderer + ImportAll> Element for SurfaceEffect<R>
where
    R::TextureId: 'static,
{
    fn id(&self) -> &Id {
        self.inner.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.damage.current()
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }
    fn transform(&self) -> Transform {
        self.inner.transform()
    }
    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }
    fn kind(&self) -> Kind {
        self.inner.kind()
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        if commit == Some(self.current_commit()) {
            return DamageSet::default();
        }
        if self.pointwise_rounding
            && let Some(previous) = self.damage.previous_buffer(commit)
        {
            return self.inner.damage_since(scale, Some(previous));
        }
        DamageSet::from_slice(&[Rectangle::from_size(self.geometry(scale).size)])
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        // v_coords is in buffer coordinates. Only claim the central opaque
        // area when the buffer is neither cropped nor transformed; arbitrary
        // GLSL and translucent clients retain conservative occlusion.
        if !self.pointwise_rounding || self.inner.transform() != Transform::Normal {
            return OpaqueRegions::default();
        }
        let WaylandSurfaceTexture::Texture(texture) = self.inner.texture() else {
            return OpaqueRegions::default();
        };
        if self.inner.src() != Rectangle::from_size(texture.size().to_f64()) {
            return OpaqueRegions::default();
        }
        let safe =
            rounded_opaque_rectangles(self.geometry(scale).size, self.radius, self.edge_margin);
        self.inner
            .opaque_regions(scale)
            .into_iter()
            .flat_map(|region| {
                safe.iter()
                    .filter_map(move |safe| region.intersection(*safe))
            })
            .collect()
    }
}

impl<R: EffectsRenderer> RenderElement<R> for SurfaceEffect<R>
where
    R::TextureId: 'static,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        let radius = self.radius * dst.size.w as f32 / self.size.w.max(1) as f32;
        let uniforms = sized_uniforms(&self.uniforms, dst.size, radius);
        R::gles_frame(frame).override_default_tex_program(self.program.clone(), uniforms);
        let result = self.inner.draw(frame, src, dst, damage, opaque, cache);
        R::gles_frame(frame).clear_tex_program_override();
        result
    }
    fn underlying_storage(&self, _: &mut R) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[derive(Debug, Clone)]
pub struct GlassElement {
    id: Id,
    geometry: Rectangle<i32, Physical>,
    program: GlesTexProgram,
    uniforms: Vec<Uniform<'static>>,
    radius: f32,
    revision: u64,
}

impl Element for GlassElement {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        (self.revision as usize).into()
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(
            self.geometry
                .size
                .to_f64()
                .to_logical(1.0)
                .to_buffer(1.0, Transform::Normal),
        )
    }
    fn geometry(&self, _: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }
    fn is_framebuffer_effect(&self) -> bool {
        true
    }
}

impl<R: EffectsRenderer> RenderElement<R> for GlassElement {
    fn capture_framebuffer(
        &self,
        frame: &mut R::Frame<'_, '_>,
        _: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        cache: &UserDataMap,
    ) -> Result<(), R::Error> {
        capture_glass(R::gles_frame(frame), dst, cache).map_err(R::effect_error)
    }
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        _: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        let Some(capture) = cache.and_then(|c| c.get::<RefCell<Option<GlassCapture>>>()) else {
            return Ok(());
        };
        let capture = capture.borrow();
        let Some(capture) = capture.as_ref() else {
            return Ok(());
        };
        // The scene's damage is relative to the full window; this draw only
        // covers its visible intersection and uses the same screen pixels.
        let visible = capture.screen;
        let offset = visible.loc - dst.loc;
        let local_visible = Rectangle::new(offset, visible.size);
        let damage: Vec<_> = damage
            .iter()
            .filter_map(|damage| {
                damage.intersection(local_visible).map(|mut damage| {
                    damage.loc -= offset;
                    damage
                })
            })
            .collect();
        if damage.is_empty() {
            return Ok(());
        }
        let radius = self.radius * dst.size.w as f32 / self.geometry.size.w.max(1) as f32;
        let mut uniforms = sized_uniforms(&self.uniforms, dst.size, radius);
        uniforms.extend([
            Uniform::new(
                "u_capture_size",
                [visible.size.w as f32, visible.size.h as f32],
            ),
            Uniform::new("u_capture_offset", [offset.x as f32, offset.y as f32]),
            Uniform::new("u_capture_uv_x", capture.uv_x),
            Uniform::new("u_capture_uv_y", capture.uv_y),
        ]);
        R::gles_frame(frame)
            .render_texture_from_to(
                &capture.texture,
                Rectangle::from_size(capture.texture.size().to_f64()),
                visible,
                &damage,
                &[],
                Transform::Normal,
                1.0,
                Some(&self.program),
                &uniforms,
            )
            .map_err(R::effect_error)
    }
}

#[derive(Debug)]
struct GlassCapture {
    texture: GlesTexture,
    screen: Rectangle<i32, Physical>,
    uv_x: [f32; 3],
    uv_y: [f32; 3],
}

#[derive(Debug)]
struct GlassRegion {
    screen: Rectangle<i32, Physical>,
    framebuffer: Rectangle<i32, Physical>,
    uv_x: [f32; 3],
    uv_y: [f32; 3],
}

/// Map the visible screen rectangle to the underlying framebuffer. Projection
/// handles rotated and reflected outputs as well as the ordinary orientation.
fn glass_region(
    window: Rectangle<i32, Physical>,
    viewport: Size<i32, Physical>,
    framebuffer: Size<i32, Physical>,
    projection: &[f32; 9],
) -> Option<GlassRegion> {
    let screen = window.intersection(Rectangle::from_size(viewport))?;
    if screen.is_empty() {
        return None;
    }
    let project = |x: i32, y: i32| -> [f32; 2] {
        let x = x as f32;
        let y = y as f32;
        [
            ((projection[0] * x + projection[3] * y + projection[6] + 1.0)
                * framebuffer.w as f32
                * 0.5)
                .round(),
            ((projection[1] * x + projection[4] * y + projection[7] + 1.0)
                * framebuffer.h as f32
                * 0.5)
                .round(),
        ]
    };
    let origin = project(screen.loc.x, screen.loc.y);
    let right = project(screen.loc.x + screen.size.w, screen.loc.y);
    let bottom = project(screen.loc.x, screen.loc.y + screen.size.h);
    let far = project(screen.loc.x + screen.size.w, screen.loc.y + screen.size.h);
    let min_x = origin[0].min(right[0]).min(bottom[0]).min(far[0]) as i32;
    let min_y = origin[1].min(right[1]).min(bottom[1]).min(far[1]) as i32;
    let max_x = origin[0].max(right[0]).max(bottom[0]).max(far[0]) as i32;
    let max_y = origin[1].max(right[1]).max(bottom[1]).max(far[1]) as i32;
    let framebuffer_rect =
        Rectangle::new((min_x, min_y).into(), (max_x - min_x, max_y - min_y).into())
            .intersection(Rectangle::from_size(framebuffer))?;
    if framebuffer_rect.is_empty() {
        return None;
    }
    let w = framebuffer_rect.size.w as f32;
    let h = framebuffer_rect.size.h as f32;
    Some(GlassRegion {
        screen,
        framebuffer: framebuffer_rect,
        uv_x: [
            (right[0] - origin[0]) / w,
            (bottom[0] - origin[0]) / w,
            (origin[0] - framebuffer_rect.loc.x as f32) / w,
        ],
        uv_y: [
            (right[1] - origin[1]) / h,
            (bottom[1] - origin[1]) / h,
            (origin[1] - framebuffer_rect.loc.y as f32) / h,
        ],
    })
}

fn capture_glass(
    frame: &mut GlesFrame<'_, '_>,
    dst: Rectangle<i32, Physical>,
    cache: &UserDataMap,
) -> Result<(), GlesError> {
    cache.insert_if_missing(|| RefCell::new(None::<GlassCapture>));
    let mut capture = cache
        .get::<RefCell<Option<GlassCapture>>>()
        .unwrap()
        .borrow_mut();
    let viewport = frame.output_size();
    let framebuffer = frame.transformation().transform_size(viewport);
    let Some(region) = glass_region(dst, viewport, framebuffer, frame.projection()) else {
        *capture = None;
        return Ok(());
    };
    let size = region
        .framebuffer
        .size
        .to_logical(1)
        .to_buffer(1, Transform::Normal);
    if capture
        .as_ref()
        .is_none_or(|capture| capture.texture.size() != size)
    {
        *capture = Some(GlassCapture {
            texture: frame
                .renderer()
                .as_mut()
                .create_buffer(Fourcc::Argb8888, size)?,
            screen: region.screen,
            uv_x: region.uv_x,
            uv_y: region.uv_y,
        });
    }
    let capture = capture.as_mut().unwrap();
    capture.screen = region.screen;
    capture.uv_x = region.uv_x;
    capture.uv_y = region.uv_y;
    let mut target = frame.renderer().as_mut().bind(&mut capture.texture)?;
    let sync = frame.blit_to(
        &mut target,
        region.framebuffer,
        Rectangle::from_size(region.framebuffer.size),
        TextureFilter::Nearest,
    )?;
    frame.renderer().as_mut().wait(&sync)?;
    Ok(())
}

fn sized_uniforms(
    uniforms: &[Uniform<'static>],
    size: Size<i32, Physical>,
    radius: f32,
) -> Vec<Uniform<'static>> {
    uniforms
        .iter()
        .map(|uniform| match uniform.name.as_ref() {
            "u_size" => Uniform::new("u_size", [size.w as f32, size.h as f32]),
            "u_radius" => Uniform::new("u_radius", radius),
            _ => uniform.clone(),
        })
        .collect()
}

fn rounded_opaque_rectangles(
    size: Size<i32, Physical>,
    radius: f32,
    edge_margin: f32,
) -> Vec<Rectangle<i32, Physical>> {
    // Leave a physical pixel for mask antialiasing and wrapper rounding,
    // including when the camera scales this element down.
    let edge = edge_margin.ceil() as i32;
    let inset = (radius.min(size.w.min(size.h) as f32 * 0.5) + edge_margin).ceil() as i32;
    [
        (
            edge,
            inset,
            size.w.saturating_sub(edge.saturating_mul(2)),
            size.h.saturating_sub(inset.saturating_mul(2)),
        ),
        (
            inset,
            edge,
            size.w.saturating_sub(inset.saturating_mul(2)),
            size.h.saturating_sub(edge.saturating_mul(2)),
        ),
    ]
    .into_iter()
    .filter(|&(_, _, width, height)| width > 0 && height > 0)
    .map(|(x, y, width, height)| Rectangle::new((x, y).into(), (width, height).into()))
    .collect()
}

#[derive(Debug)]
struct Decorations {
    glass_id: Id,
    borders: [SolidColorBuffer; 4],
    surfaces: HashMap<(usize, Id), SurfaceDamage>,
}

fn rendered_border_width(
    requested: i32,
    location: Point<i32, Physical>,
    size: Size<i32, Physical>,
    zoom: f64,
) -> i32 {
    // Solid elements and Smithay's camera wrapper use i32 rectangles. Limit
    // their entire extent before creating them, including the later zoom;
    // saturating only width + 2 * border still leaves overflowing endpoints.
    let zoom = zoom.max(1.0);
    let origin = f64::from(location.x).abs().max(f64::from(location.y).abs());
    let extent = f64::from(size.w.max(size.h).max(0)) * zoom;
    let available = (f64::from(i32::MAX) - origin - extent).max(0.0);
    requested.min((available / (2.0 * zoom)).floor() as i32)
}

pub fn decorate<R: EffectsRenderer>(
    window: &WindowElement,
    renderer: &mut R,
    elements: Vec<WindowPrimitive<R>>,
    location: Point<i32, Physical>,
    scale: Scale<f64>,
) -> Vec<WindowPrimitive<R>>
where
    R::TextureId: Clone + 'static,
{
    let Some(shared) = window.user_data().get::<SharedEffects>() else {
        return elements;
    };
    let mut effects = shared.borrow_mut();
    // Fullscreen surfaces retain the direct-scanout path.
    if window.view().is_some_and(|v| v.fullscreen) {
        return elements;
    }
    let active = effects.visual.radius > 0.0
        || effects.visual.shader.is_some()
        || !effects.visual.event_shaders.is_empty();
    let context = renderer.gles().egl_context().get_context_handle() as usize;
    let programs = active.then(|| effects.programs(renderer.gles())).flatten();
    let revision = effects.uniform_revision();
    window.user_data().insert_if_missing(|| {
        RefCell::new(Decorations {
            surfaces: HashMap::new(),
            glass_id: Id::new(),
            borders: std::array::from_fn(|_| SolidColorBuffer::default()),
        })
    });
    let mut decorations = window
        .user_data()
        .get::<RefCell<Decorations>>()
        .unwrap()
        .borrow_mut();
    let surface_ids: Vec<_> = elements
        .iter()
        .filter_map(|element| {
            if let WindowPrimitive::Window(inner) = element {
                Some(inner.id().clone())
            } else {
                None
            }
        })
        .collect();
    decorations
        .surfaces
        .retain(|(_, id), _| surface_ids.contains(id));
    let mut result = Vec::with_capacity(elements.len() + 5);
    for element in elements {
        match (element, &programs) {
            (WindowPrimitive::Window(inner), Some(programs)) => {
                let size = inner.geometry(scale).size;
                let damage = decorations
                    .surfaces
                    .entry((context, inner.id().clone()))
                    .or_default();
                damage.record(
                    inner.current_commit(),
                    if programs.pointwise_rounding {
                        (programs.id, 0, 0)
                    } else {
                        (programs.id, revision.0, revision.1)
                    },
                );
                result.push(WindowPrimitive::Effect(SurfaceEffect {
                    inner,
                    program: programs.surface.clone(),
                    uniforms: effects.uniforms([size.w as f32, size.h as f32]),
                    radius: effects.visual.radius * scale.x as f32,
                    size,
                    pointwise_rounding: programs.pointwise_rounding,
                    edge_margin: (2.0 / window.zoom()).max(1.0) as f32,
                    damage: damage.clone(),
                }));
            }
            (element, _) => result.push(element),
        }
    }

    let size = window.native_size();
    let width = (size[0] * scale.x).round() as i32;
    let height = (size[1] * scale.y).round() as i32;
    if let Some(program) = programs.and_then(|p| p.glass) {
        result.push(WindowPrimitive::Glass(GlassElement {
            id: decorations.glass_id.clone(),
            geometry: Rectangle::new(location, (width, height).into()),
            program,
            uniforms: effects.uniforms([width as f32, height as f32]),
            radius: effects.visual.radius * scale.x as f32,
            // The built-in glass pass does not use time/event uniforms. Its
            // backdrop dependency already schedules recapture when needed.
            revision: effects.generation,
        }));
    }
    let border = rendered_border_width(
        effects.visual.border_width,
        location,
        (width, height).into(),
        window.zoom(),
    );
    if border > 0 {
        let double_border = border.saturating_mul(2);
        let rectangles = [
            (-border, -border, width.saturating_add(double_border), border),
            (-border, height, width.saturating_add(double_border), border),
            (-border, 0, border, height),
            (width, 0, border, height),
        ];
        for (buffer, (x, y, w, h)) in decorations.borders.iter_mut().zip(rectangles) {
            buffer.update((w, h), effects.visual.border);
            result.push(WindowPrimitive::Decoration(
                SolidColorRenderElement::from_buffer(
                    buffer,
                    Point::from((location.x.saturating_add(x), location.y.saturating_add(y))),
                    1.0,
                    1.0,
                    Kind::Unspecified,
                ),
            ));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const NORMAL_PROJECTION: [f32; 9] = [
        2.0 / 1280.0,
        0.0,
        0.0,
        0.0,
        2.0 / 720.0,
        0.0,
        -1.0,
        -1.0,
        1.0,
    ];

    #[test]
    fn extreme_borders_stay_representable_before_and_after_camera_zoom() {
        for zoom in [0.05, 0.5, 1.0, 2.0, 8.0] {
            for location in [(100, 100), (-16_000_000, 16_000_000)] {
                let location: Point<i32, Physical> = location.into();
                let size: Size<i32, Physical> = (256, 128).into();
                let border = rendered_border_width(i32::MAX, location, size, zoom);
                assert!(border > 0);
                for (origin, extent) in [(location.x, size.w), (location.y, size.h)] {
                    let minimum = origin - border;
                    let width = extent + 2 * border;
                    let maximum = minimum + width;
                    assert!(maximum >= minimum);
                    let scaled_minimum = f64::from(origin) - f64::from(border) * zoom;
                    let scaled_width = f64::from(width) * zoom;
                    let scaled_maximum = scaled_minimum + scaled_width;
                    for value in [scaled_minimum, scaled_width, scaled_maximum] {
                        assert!((f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value));
                    }
                }
                assert_eq!(rendered_border_width(3, location, size, zoom), 3);
            }
        }
        assert_eq!(
            rendered_border_width(i32::MAX, (i32::MIN, 0).into(), (256, 128).into(), 1.0),
            0
        );
    }

    #[test]
    fn magnified_glass_never_allocates_outside_the_output() {
        let window = Rectangle::new((-6000, -3000).into(), (15360, 8640).into());
        let region = glass_region(
            window,
            (1280, 720).into(),
            (1280, 720).into(),
            &NORMAL_PROJECTION,
        )
        .unwrap();
        assert_eq!(region.screen, Rectangle::from_size((1280, 720).into()));
        assert_eq!(region.framebuffer, Rectangle::from_size((1280, 720).into()));
        assert_eq!(region.uv_x, [1.0, 0.0, 0.0]);
        assert_eq!(region.uv_y, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn clipped_glass_preserves_position_and_framebuffer_orientation() {
        let window = Rectangle::new((-100, 80).into(), (400, 320).into());
        let normal = glass_region(
            window,
            (1280, 720).into(),
            (1280, 720).into(),
            &NORMAL_PROJECTION,
        )
        .unwrap();
        assert_eq!(
            normal.screen,
            Rectangle::new((0, 80).into(), (300, 320).into())
        );
        assert_eq!(normal.framebuffer, normal.screen);
        // A quarter-turned output maps screen x to framebuffer y and reverses
        // screen y along framebuffer x. The shader receives this exact map.
        let rotated_projection = [
            0.0,
            2.0 / 720.0,
            0.0,
            -2.0 / 1280.0,
            0.0,
            0.0,
            1.0,
            -1.0,
            1.0,
        ];
        let rotated = glass_region(
            window,
            (720, 1280).into(),
            (1280, 720).into(),
            &rotated_projection,
        )
        .unwrap();
        assert_eq!(
            rotated.framebuffer,
            Rectangle::new((880, 0).into(), (320, 300).into())
        );
        assert_eq!(rotated.uv_x, [0.0, -1.0, 1.0]);
        assert_eq!(rotated.uv_y, [1.0, 0.0, 0.0]);
        assert!(
            glass_region(
                Rectangle::new((2000, 0).into(), (100, 100).into()),
                (1280, 720).into(),
                (1280, 720).into(),
                &NORMAL_PROJECTION
            )
            .is_none()
        );
    }

    #[test]
    fn rounded_damage_preserves_buffer_changes_but_invalidates_shader_changes() {
        let mut damage = SurfaceDamage::default();
        damage.record(10.into(), (1, 0, 0));
        let previous = damage.current();
        damage.record(11.into(), (1, 0, 0));
        assert_eq!(damage.previous_buffer(Some(previous)), Some(10.into()));
        let stable = damage.current();
        damage.record(11.into(), (1, 0, 0));
        assert_eq!(stable, damage.current());
        damage.record(11.into(), (2, 0, 0));
        assert_eq!(damage.previous_buffer(Some(previous)), None);
        assert_eq!(damage.previous_buffer(Some(11.into())), None);
        for buffer in 12..40 {
            damage.record(buffer.into(), (2, 0, 0));
        }
        assert_eq!(damage.history.len(), 16);
        assert_eq!(damage.previous_buffer(Some(stable)), None);
    }

    #[test]
    fn shader_and_uniform_changes_have_independent_damage_revisions() {
        let mut damage = SurfaceDamage::default();
        // Summing the event counter and animation frame aliases these states.
        damage.record(10.into(), (1, 10, 20));
        let previous = damage.current();
        damage.record(10.into(), (1, 30, 0));
        assert_ne!(previous, damage.current());
        assert_eq!(damage.previous_buffer(Some(previous)), None);
        let previous = damage.current();
        // A cached shader switch also damages an otherwise unchanged buffer.
        damage.record(10.into(), (2, 30, 0));
        assert_ne!(previous, damage.current());
        assert_eq!(damage.previous_buffer(Some(previous)), None);
    }

    #[test]
    fn tiny_rounded_surfaces_have_no_opaque_interior() {
        for size in [(0, 0), (1, 1), (2, 20), (5, 5), (15, 15)] {
            for margin in [1.0, 40.0, f32::MAX] {
                assert!(rounded_opaque_rectangles(size.into(), 12.0, margin).is_empty());
            }
        }
    }

    #[test]
    fn rounded_opaque_regions_exclude_all_antialiased_pixels_at_any_zoom() {
        let size: Size<i32, Physical> = (120, 80).into();
        for zoom in [0.05f32, 0.5, 1.0, 2.0, 8.0] {
            let safe = rounded_opaque_rectangles(size, 12.0, (2.0 / zoom).max(1.0));
            for y in 0..size.h {
                for x in 0..size.w {
                    if !safe.iter().any(|rect| rect.contains(Point::from((x, y)))) {
                        continue;
                    }
                    let px = (x as f32 + 0.5) * zoom;
                    let py = (y as f32 + 0.5) * zoom;
                    let radius = 12.0 * zoom;
                    let qx = (px - size.w as f32 * zoom * 0.5).abs() - size.w as f32 * zoom * 0.5
                        + radius;
                    let qy = (py - size.h as f32 * zoom * 0.5).abs() - size.h as f32 * zoom * 0.5
                        + radius;
                    let distance = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
                    assert!(
                        distance <= -1.0,
                        "opaque pixel entered mask antialiasing at zoom={zoom}"
                    );
                }
            }
        }
    }
}
