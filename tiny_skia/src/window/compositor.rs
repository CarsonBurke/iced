use crate::core::{Color, Rectangle, Size};
use crate::graphics::compositor::{self, Information};
use crate::graphics::damage;
use crate::graphics::error::{self, Error};
use crate::graphics::{self, Shell, Viewport};
use crate::window::commit::Committer;
use crate::{Layer, Renderer, Settings, region};

use std::collections::VecDeque;
use std::num::NonZeroU32;

pub struct Compositor {
    context: softbuffer::Context<Box<dyn compositor::Display>>,
    settings: Settings,
}

pub struct Surface {
    /// Declared before `window`, so it is dropped before the window it
    /// points into.
    committer: Committer,
    window: softbuffer::Surface<
        Box<dyn compositor::Display>,
        Box<dyn compositor::Window>,
    >,
    clip_mask: tiny_skia::Mask,
    layer_stack: VecDeque<Vec<Layer>>,
    background_color: Color,
    max_age: u8,
}

impl crate::graphics::Compositor for Compositor {
    type Renderer = Renderer;
    type Surface = Surface;

    async fn with_backend(
        settings: graphics::Settings,
        display: impl compositor::Display,
        _compatible_window: impl compositor::Window,
        _shell: Shell,
        backend: Option<&str>,
    ) -> Result<Self, Error> {
        match backend {
            None | Some("tiny-skia") | Some("tiny_skia") => {
                Ok(new(settings.into(), display))
            }
            Some(backend) => Err(Error::GraphicsAdapterNotFound {
                backend: "tiny-skia",
                reason: error::Reason::DidNotMatch {
                    preferred_backend: backend.to_owned(),
                },
            }),
        }
    }

    fn create_renderer(&self) -> Self::Renderer {
        Renderer::new(
            self.settings.default_font,
            self.settings.default_text_size,
        )
    }

    fn create_surface<W: compositor::Window + Clone>(
        &mut self,
        window: W,
        width: u32,
        height: u32,
    ) -> Self::Surface {
        let window = softbuffer::Surface::new(
            &self.context,
            Box::new(window.clone()) as _,
        )
        .expect("Create softbuffer surface for window");

        let mut surface = Surface {
            committer: Committer::default(),
            window,
            clip_mask: tiny_skia::Mask::new(1, 1).expect("Create clip mask"),
            layer_stack: VecDeque::new(),
            background_color: Color::TRANSPARENT,
            max_age: 0,
        };

        if width > 0 && height > 0 {
            self.configure_surface(&mut surface, width, height);
        }

        surface
    }

    fn configure_surface(
        &mut self,
        surface: &mut Self::Surface,
        width: u32,
        height: u32,
    ) {
        surface
            .window
            .resize(
                NonZeroU32::new(width).expect("Non-zero width"),
                NonZeroU32::new(height).expect("Non-zero height"),
            )
            .expect("Resize surface");

        surface.clip_mask =
            tiny_skia::Mask::new(width, height).expect("Create clip mask");
        surface.layer_stack.clear();
    }

    fn information(&self) -> Information {
        Information {
            adapter: String::from("CPU"),
            backend: String::from("tiny-skia"),
        }
    }

    fn present(
        &mut self,
        renderer: &mut Self::Renderer,
        surface: &mut Self::Surface,
        viewport: &Viewport,
        background_color: Color,
        on_pre_present: impl FnOnce(),
    ) -> Result<(), compositor::SurfaceError> {
        present(
            renderer,
            surface,
            viewport,
            background_color,
            on_pre_present,
        )
    }

    fn screenshot(
        &mut self,
        renderer: &mut Self::Renderer,
        viewport: &Viewport,
        background_color: Color,
    ) -> Vec<u8> {
        screenshot(renderer, viewport, background_color)
    }
}

pub fn new(
    settings: Settings,
    display: impl compositor::Display,
) -> Compositor {
    #[allow(unsafe_code)]
    let context = softbuffer::Context::new(Box::new(display) as _)
        .expect("Create softbuffer context");

    Compositor { context, settings }
}

pub fn present(
    renderer: &mut Renderer,
    surface: &mut Surface,
    viewport: &Viewport,
    background_color: Color,
    on_pre_present: impl FnOnce(),
) -> Result<(), compositor::SurfaceError> {
    let result = draw(
        renderer,
        surface,
        viewport,
        background_color,
        on_pre_present,
    );
    if result.is_err() {
        // The shell asked for a frame callback with this redraw and holds the
        // next one until it comes, so a failed present still commits; the
        // retry after the surface is recreated would otherwise never run.
        surface.committer.commit(surface.window.window().as_ref());
    }
    result
}

fn draw(
    renderer: &mut Renderer,
    surface: &mut Surface,
    viewport: &Viewport,
    background_color: Color,
    on_pre_present: impl FnOnce(),
) -> Result<(), compositor::SurfaceError> {
    let physical_size = viewport.physical_size();

    let diff = |last_layers: &[Layer], layers: &[Layer]| {
        damage::diff(
            last_layers,
            layers,
            |layer| vec![layer.bounds],
            Layer::damage,
        )
    };

    // What changed since the frame on screen.
    let changes = surface
        .layer_stack
        .front()
        .filter(|_| surface.background_color == background_color)
        .map(|last_layers| diff(last_layers, renderer.layers()));

    if changes.as_ref().is_some_and(Vec::is_empty) {
        // Nothing on screen would change: don't draw or attach a buffer, which
        // would make the compositor re-upload and re-composite an identical
        // surface. Commit the surface alone, so the frame callback the shell
        // asked for with this redraw still comes and the next redraw is not
        // held back for good.
        surface.committer.commit(surface.window.window().as_ref());

        return Ok(());
    }

    let mut buffer = surface
        .window
        .buffer_mut()
        .map_err(|_| compositor::SurfaceError::Lost)?;

    let age = buffer.age();

    surface.max_age = surface.max_age.max(age);
    surface.layer_stack.truncate(surface.max_age as usize);

    // What changed since the frame this buffer last held, which is what
    // needs drawing into it.
    let damage = match age {
        0 => None,
        1 => changes.clone(),
        _ => surface
            .layer_stack
            .get(age as usize - 1)
            .filter(|_| surface.background_color == background_color)
            .map(|last_layers| diff(last_layers, renderer.layers())),
    }
    .unwrap_or_else(|| vec![Rectangle::with_size(viewport.logical_size())]);

    surface.layer_stack.push_front(renderer.layers().to_vec());
    surface.background_color = background_color;

    let mut pixels = tiny_skia::PixmapMut::from_bytes(
        bytemuck::cast_slice_mut(&mut buffer),
        physical_size.width,
        physical_size.height,
    )
    .expect("Create pixel map");

    renderer.draw(
        &mut pixels,
        &mut surface.clip_mask,
        viewport,
        &damage,
        background_color,
    );

    // Tell the compositor which pixels differ from the frame on screen,
    // instead of damaging the whole buffer.
    let regions: Vec<softbuffer::Rect> = changes
        .map(|changes| {
            region::from_damage(
                &changes,
                viewport.scale_factor() as f32,
                physical_size.width,
                physical_size.height,
            )
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|region| {
            Some(softbuffer::Rect {
                x: region.x,
                y: region.y,
                width: NonZeroU32::new(region.width)?,
                height: NonZeroU32::new(region.height)?,
            })
        })
        .collect();

    on_pre_present();

    if regions.is_empty() {
        buffer.present()
    } else {
        buffer.present_with_damage(&regions)
    }
    .map_err(|_| compositor::SurfaceError::Lost)
}

pub fn screenshot(
    renderer: &mut Renderer,
    viewport: &Viewport,
    background_color: Color,
) -> Vec<u8> {
    let size = viewport.physical_size();

    let mut offscreen_buffer: Vec<u32> =
        vec![0; size.width as usize * size.height as usize];

    let mut clip_mask = tiny_skia::Mask::new(size.width, size.height)
        .expect("Create clip mask");

    renderer.draw(
        &mut tiny_skia::PixmapMut::from_bytes(
            bytemuck::cast_slice_mut(&mut offscreen_buffer),
            size.width,
            size.height,
        )
        .expect("Create offscreen pixel map"),
        &mut clip_mask,
        viewport,
        &[Rectangle::with_size(Size::new(
            size.width as f32,
            size.height as f32,
        ))],
        background_color,
    );

    offscreen_buffer.iter().fold(
        Vec::with_capacity(offscreen_buffer.len() * 4),
        |mut acc, pixel| {
            const A_MASK: u32 = 0xFF_00_00_00;
            const R_MASK: u32 = 0x00_FF_00_00;
            const G_MASK: u32 = 0x00_00_FF_00;
            const B_MASK: u32 = 0x00_00_00_FF;

            let a = ((A_MASK & pixel) >> 24) as u8;
            let r = ((R_MASK & pixel) >> 16) as u8;
            let g = ((G_MASK & pixel) >> 8) as u8;
            let b = (B_MASK & pixel) as u8;

            acc.extend([r, g, b, a]);
            acc
        },
    )
}
