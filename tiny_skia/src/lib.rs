#![allow(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
pub mod window;

mod engine;
mod layer;
mod primitive;
mod region;
mod settings;
mod text;

#[cfg(feature = "image")]
mod raster;

#[cfg(feature = "svg")]
mod vector;

#[cfg(feature = "geometry")]
pub mod geometry;

use iced_debug as debug;
pub use iced_graphics as graphics;
pub use iced_graphics::core;

pub use layer::Layer;
pub use primitive::Primitive;
pub use settings::Settings;

#[cfg(feature = "geometry")]
pub use geometry::Geometry;

use crate::core::renderer;
use crate::core::{
    Background, Color, Font, Pixels, Point, Rectangle, Size, Transformation,
    Vector,
};
use crate::engine::Engine;
use crate::graphics::Viewport;
use crate::graphics::compositor;
use crate::graphics::text::{Editor, Paragraph, Raw};

/// A [`tiny-skia`] graphics renderer for [`iced`].
///
/// [`tiny-skia`]: https://github.com/RazrFalcon/tiny-skia
/// [`iced`]: https://github.com/iced-rs/iced
#[derive(Debug)]
pub struct Renderer {
    default_font: Font,
    default_text_size: Pixels,
    layers: layer::Stack,
    engine: Engine, // TODO: Shared engine
    /// Pixels of the damage region being drawn, reused across frames.
    scratch: Vec<u8>,
}

impl Renderer {
    pub fn new(default_font: Font, default_text_size: Pixels) -> Self {
        Self {
            default_font,
            default_text_size,
            layers: layer::Stack::new(),
            engine: Engine::new(),
            scratch: Vec::new(),
        }
    }

    pub fn layers(&mut self) -> &[Layer] {
        self.layers.flush();
        self.layers.as_slice()
    }

    /// Draws the damaged parts of the current frame into `pixels`.
    ///
    /// The damage is merged into disjoint, pixel-aligned regions first (see
    /// [`region::from_damage`]). A region smaller than the surface is drawn
    /// into a scratch pixmap of its own size, translated by a whole number of
    /// pixels, and copied back: the pixmap's edges then clip every
    /// primitive for free, so a card or a background spanning the surface
    /// costs only the pixels it has inside the region, instead of being
    /// rasterized whole and masked out for every region it touches.
    pub fn draw(
        &mut self,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        viewport: &Viewport,
        damage: &[Rectangle],
        background_color: Color,
    ) {
        let scale_factor = viewport.scale_factor() as f32;
        let (width, height) = (pixels.width(), pixels.height());

        self.layers.flush();

        for region in region::from_damage(damage, scale_factor, width, height) {
            let region =
                self.enclose_curves(region, scale_factor, width, height);

            if region.width == width && region.height == height {
                self.draw_region(
                    pixels,
                    clip_mask,
                    Point::ORIGIN,
                    scale_factor,
                    background_color,
                );

                continue;
            }

            let (region_width, region_height) =
                (region.width as usize, region.height as usize);

            let mut buffer = std::mem::take(&mut self.scratch);
            buffer
                .resize(buffer.len().max(region_width * region_height * 4), 0);

            let mut scratch = tiny_skia::PixmapMut::from_bytes(
                &mut buffer[..region_width * region_height * 4],
                region.width,
                region.height,
            )
            .expect("Create scratch pixmap");

            let mut scratch_mask =
                tiny_skia::Mask::new(region.width, region.height)
                    .expect("Create scratch clip mask");

            self.draw_region(
                &mut scratch,
                &mut scratch_mask,
                Point::new(region.x as f32, region.y as f32),
                scale_factor,
                background_color,
            );

            let stride = width as usize * 4;
            let row = region_width * 4;
            let source = scratch.data_mut();
            let target = pixels.data_mut();

            for y in 0..region_height {
                let offset =
                    (region.y as usize + y) * stride + region.x as usize * 4;

                target[offset..offset + row]
                    .copy_from_slice(&source[y * row..(y + 1) * row]);
            }

            self.scratch = buffer;
        }

        self.engine.trim();
    }

    /// Grows `region` until it wholly holds every curved outline it cuts.
    ///
    /// The edges of the pixmap a region is drawn into clip what is drawn,
    /// and tiny-skia clips a curve by chopping it, which flattens it into
    /// slightly different segments: its edge pixels would be shaded unlike
    /// the same pixels of a full frame. Straight, axis-aligned edges clip
    /// exactly, so a rounded quad only needs the region to hold its corners.
    fn enclose_curves(
        &self,
        region: Rectangle<u32>,
        scale_factor: f32,
        width: u32,
        height: u32,
    ) -> Rectangle<u32> {
        let mut bounds = Rectangle::<f32>::from(region);

        loop {
            let mut grown = bounds;
            let mut enclose = |curve: Rectangle| {
                if curve.intersects(&grown) && !curve.is_within(&grown) {
                    grown = grown.union(&curve);
                }
            };

            for layer in self.layers.iter() {
                for (quad, background) in &layer.quads {
                    let quad_bounds = quad.bounds * scale_factor;

                    if !quad_bounds.intersects(&bounds) {
                        continue;
                    }

                    let largest = <[f32; 4]>::from(quad.border.radius)
                        .into_iter()
                        .fold(0.0, f32::max);

                    if largest <= 0.0 {
                        continue;
                    }

                    // How far a corner piece reaches into the quad, with a
                    // pixel for anti-aliasing and one for rounding to the
                    // pixel grid.
                    let reach =
                        (largest + quad.border.width) * scale_factor + 2.0;
                    let outline = quad_bounds.expand(1.0);

                    // A shape with no straight run between its corners, or
                    // a gradient, is drawn as one path.
                    if 2.0 * reach >= outline.width.min(outline.height)
                        || matches!(background, Background::Gradient(_))
                    {
                        enclose(outline);
                        continue;
                    }

                    let (right, bottom) =
                        (outline.x + outline.width, outline.y + outline.height);

                    for (x, y) in [
                        (outline.x, outline.y),
                        (right - reach, outline.y),
                        (right - reach, bottom - reach),
                        (outline.x, bottom - reach),
                    ] {
                        enclose(Rectangle {
                            x,
                            y,
                            width: reach,
                            height: reach,
                        });
                    }
                }

                for group in &layer.primitives {
                    for primitive in group.as_slice() {
                        enclose(
                            (primitive.visible_bounds()
                                * group.transformation())
                            .expand(1.0)
                                * scale_factor,
                        );
                    }
                }

                for image in &layer.images {
                    enclose(image.bounds().expand(1.0) * scale_factor);
                }
            }

            if grown == bounds {
                break;
            }

            bounds = grown;
        }

        let left = bounds.x.floor().max(0.0);
        let top = bounds.y.floor().max(0.0);
        let right = (bounds.x + bounds.width).ceil().min(width as f32);
        let bottom = (bounds.y + bounds.height).ceil().min(height as f32);

        Rectangle {
            x: left as u32,
            y: top as u32,
            width: (right - left) as u32,
            height: (bottom - top) as u32,
        }
    }

    /// Draws the frame into `pixels`, which holds the part of the surface
    /// starting at `origin`, in physical pixels.
    fn draw_region(
        &mut self,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        origin: Point,
        scale_factor: f32,
        background_color: Color,
    ) {
        pixels.fill(engine::into_color(background_color));

        let damage_bounds = Rectangle::new(
            origin,
            Size::new(pixels.width() as f32, pixels.height() as f32),
        );
        let translation = Transformation::translate(-origin.x, -origin.y);
        let offset = Vector::new(-origin.x, -origin.y);

        for layer in self.layers.iter() {
            let Some(layer_bounds) = damage_bounds
                .intersection(&(layer.bounds * scale_factor))
                .map(|bounds| bounds + offset)
            else {
                continue;
            };

            // A mask is only needed, and only consulted, when the layer
            // leaves part of the pixmap out.
            if !engine::covers(layer_bounds, clip_mask) {
                engine::adjust_clip_mask(clip_mask, layer_bounds);
            }

            if !layer.quads.is_empty() {
                let render_span = debug::render(debug::Primitive::Quad);
                for (quad, background) in &layer.quads {
                    self.engine.draw_quad(
                        quad,
                        background,
                        translation * Transformation::scale(scale_factor),
                        pixels,
                        clip_mask,
                        layer_bounds,
                    );
                }
                render_span.finish();
            }

            if !layer.primitives.is_empty() {
                let render_span = debug::render(debug::Primitive::Triangle);

                for group in &layer.primitives {
                    let Some(group_bounds) =
                        (group.clip_bounds() * scale_factor + offset)
                            .intersection(&layer_bounds)
                    else {
                        continue;
                    };

                    if !engine::covers(group_bounds, clip_mask) {
                        engine::adjust_clip_mask(clip_mask, group_bounds);
                    }

                    for primitive in group.as_slice() {
                        self.engine.draw_primitive(
                            primitive,
                            translation
                                * Transformation::scale(scale_factor)
                                * group.transformation(),
                            pixels,
                            clip_mask,
                            group_bounds,
                        );
                    }

                    if !engine::covers(layer_bounds, clip_mask) {
                        engine::adjust_clip_mask(clip_mask, layer_bounds);
                    }
                }

                render_span.finish();
            }

            if !layer.images.is_empty() {
                let render_span = debug::render(debug::Primitive::Image);

                for image in &layer.images {
                    self.engine.draw_image(
                        image,
                        translation * Transformation::scale(scale_factor),
                        pixels,
                        clip_mask,
                        layer_bounds,
                    );
                }

                render_span.finish();
            }

            if !layer.text.is_empty() {
                let render_span = debug::render(debug::Primitive::Image);

                for group in &layer.text {
                    for text in group.as_slice() {
                        self.engine.draw_text(
                            text,
                            translation
                                * Transformation::scale(scale_factor)
                                * group.transformation(),
                            pixels,
                            clip_mask,
                            layer_bounds,
                        );
                    }
                }

                render_span.finish();
            }
        }
    }
}

impl core::Renderer for Renderer {
    fn start_layer(&mut self, bounds: Rectangle) {
        self.layers.push_clip(bounds);
    }

    fn end_layer(&mut self) {
        self.layers.pop_clip();
    }

    fn start_transformation(&mut self, transformation: Transformation) {
        self.layers.push_transformation(transformation);
    }

    fn end_transformation(&mut self) {
        self.layers.pop_transformation();
    }

    fn fill_quad(
        &mut self,
        quad: renderer::Quad,
        background: impl Into<Background>,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_quad(quad, background.into(), transformation);
    }

    fn reset(&mut self, new_bounds: Rectangle) {
        self.layers.reset(new_bounds);
    }

    fn allocate_image(
        &mut self,
        _handle: &core::image::Handle,
        callback: impl FnOnce(Result<core::image::Allocation, core::image::Error>)
        + Send
        + 'static,
    ) {
        #[cfg(feature = "image")]
        #[allow(unsafe_code)]
        // TODO: Concurrency
        callback(self.engine.raster_pipeline.load(_handle));

        #[cfg(not(feature = "image"))]
        callback(Err(core::image::Error::Unsupported));
    }
}

impl core::text::Renderer for Renderer {
    type Font = Font;
    type Paragraph = Paragraph;
    type Editor = Editor;
    type Raw = Raw;

    const ICON_FONT: Font = Font::with_name("Iced-Icons");
    const CHECKMARK_ICON: char = '\u{f00c}';
    const ARROW_DOWN_ICON: char = '\u{e800}';
    const ICED_LOGO: char = '\u{e801}';
    const SCROLL_UP_ICON: char = '\u{e802}';
    const SCROLL_DOWN_ICON: char = '\u{e803}';
    const SCROLL_LEFT_ICON: char = '\u{e804}';
    const SCROLL_RIGHT_ICON: char = '\u{e805}';

    fn default_font(&self) -> Self::Font {
        self.default_font
    }

    fn default_size(&self) -> Pixels {
        self.default_text_size
    }

    fn fill_paragraph(
        &mut self,
        text: &Self::Paragraph,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_paragraph(
            text,
            position,
            color,
            clip_bounds,
            transformation,
        );
    }

    fn fill_editor(
        &mut self,
        editor: &Self::Editor,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_editor(editor, position, color, clip_bounds, transformation);
    }

    fn fill_text(
        &mut self,
        text: core::Text,
        position: Point,
        color: Color,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_text(text, position, color, clip_bounds, transformation);
    }

    fn fill_raw(&mut self, raw: Self::Raw) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_raw(raw, transformation);
    }
}

impl graphics::text::Renderer for Renderer {
    fn fill_raw(&mut self, raw: graphics::text::Raw) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_text_raw(raw, transformation);
    }
}

#[cfg(feature = "geometry")]
impl graphics::geometry::Renderer for Renderer {
    type Geometry = Geometry;
    type Frame = geometry::Frame;

    fn new_frame(&self, bounds: Rectangle) -> Self::Frame {
        geometry::Frame::new(bounds)
    }

    fn draw_geometry(&mut self, geometry: Self::Geometry) {
        let (layer, transformation) = self.layers.current_mut();

        match geometry {
            Geometry::Live {
                primitives,
                images,
                text,
                clip_bounds,
            } => {
                layer.draw_primitive_group(
                    primitives,
                    clip_bounds,
                    transformation,
                );

                for image in images {
                    layer.draw_image(image, transformation);
                }

                layer.draw_text_group(text, clip_bounds, transformation);
            }
            Geometry::Cache(cache) => {
                layer.draw_primitive_cache(
                    cache.primitives,
                    cache.clip_bounds,
                    transformation,
                );

                for image in cache.images.iter() {
                    layer.draw_image(image.clone(), transformation);
                }

                layer.draw_text_cache(
                    cache.text,
                    cache.clip_bounds,
                    transformation,
                );
            }
        }
    }
}

impl graphics::mesh::Renderer for Renderer {
    fn draw_mesh(&mut self, _mesh: graphics::Mesh) {
        log::warn!("iced_tiny_skia does not support drawing meshes");
    }

    fn draw_mesh_cache(&mut self, _cache: iced_graphics::mesh::Cache) {
        log::warn!("iced_tiny_skia does not support drawing meshes");
    }
}

#[cfg(feature = "image")]
impl core::image::Renderer for Renderer {
    type Handle = core::image::Handle;

    fn load_image(
        &self,
        handle: &Self::Handle,
    ) -> Result<core::image::Allocation, core::image::Error> {
        self.engine.raster_pipeline.load(handle)
    }

    fn measure_image(
        &self,
        handle: &Self::Handle,
    ) -> Option<crate::core::Size<u32>> {
        self.engine.raster_pipeline.dimensions(handle)
    }

    fn draw_image(
        &mut self,
        image: core::Image,
        bounds: Rectangle,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_raster(image, bounds, clip_bounds, transformation);
    }
}

#[cfg(feature = "svg")]
impl core::svg::Renderer for Renderer {
    fn measure_svg(
        &self,
        handle: &core::svg::Handle,
    ) -> crate::core::Size<u32> {
        self.engine.vector_pipeline.viewport_dimensions(handle)
    }

    fn draw_svg(
        &mut self,
        svg: core::Svg,
        bounds: Rectangle,
        clip_bounds: Rectangle,
    ) {
        let (layer, transformation) = self.layers.current_mut();
        layer.draw_svg(svg, bounds, clip_bounds, transformation);
    }
}

impl compositor::Default for Renderer {
    type Compositor = window::Compositor;
}

impl renderer::Headless for Renderer {
    async fn new(
        default_font: Font,
        default_text_size: Pixels,
        backend: Option<&str>,
    ) -> Option<Self> {
        if backend.is_some_and(|backend| {
            !["tiny-skia", "tiny_skia"].contains(&backend)
        }) {
            return None;
        }

        Some(Self::new(default_font, default_text_size))
    }

    fn name(&self) -> String {
        "tiny-skia".to_owned()
    }

    fn screenshot(
        &mut self,
        size: Size<u32>,
        scale_factor: f32,
        background_color: Color,
    ) -> Vec<u8> {
        let viewport = Viewport::with_physical_size(size, scale_factor as f64);

        window::compositor::screenshot(self, &viewport, background_color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::text::Renderer as _;
    use crate::core::{Border, Renderer as _, Shadow, border};

    /// A card with rounded corners and a border, holding rows of rounded
    /// bars inside a clipped layer, at a fractional scale.
    fn scene(renderer: &mut Renderer, bounds: Rectangle) {
        renderer.reset(bounds);

        let quad = |bounds, radius, width| renderer::Quad {
            bounds,
            border: Border {
                color: Color::from_rgb(0.2, 0.6, 0.9),
                width,
                radius: border::radius(radius),
            },
            shadow: Shadow::default(),
            snap: false,
        };

        renderer.fill_quad(
            quad(
                Rectangle::new(Point::new(3.3, 4.6), Size::new(150.2, 97.5)),
                12.0,
                1.5,
            ),
            Color::from_rgb(0.1, 0.1, 0.12),
        );

        renderer.start_layer(Rectangle::new(
            Point::new(10.5, 20.25),
            Size::new(120.0, 70.0),
        ));

        for row in 0..12 {
            let y = 14.4 + row as f32 * 7.3;

            renderer.fill_quad(
                quad(
                    Rectangle::new(
                        Point::new(15.7, y),
                        Size::new(130.0 - row as f32 * 9.1, 4.2),
                    ),
                    2.1,
                    0.0,
                ),
                Color::from_rgba(0.9, 0.4, 0.3, 0.8),
            );
        }

        renderer.end_layer();

        for row in 0..5 {
            renderer.fill_text(
                core::Text {
                    content: format!("{} %", 10 + row * 17),
                    bounds: Size::new(60.0, 20.0),
                    size: Pixels(11.0),
                    line_height: core::text::LineHeight::default(),
                    font: Font::default(),
                    align_x: core::text::Alignment::Default,
                    align_y: core::alignment::Vertical::Top,
                    shaping: core::text::Shaping::Advanced,
                    wrapping: core::text::Wrapping::None,
                    ellipsize: core::text::Ellipsize::default(),
                },
                Point::new(100.3 + row as f32 * 3.7, 30.6 + row as f32 * 13.1),
                Color::WHITE,
                bounds,
            );
        }
    }

    #[test]
    fn regions_draw_the_same_pixels_as_a_full_frame() {
        for scale in [1.0, 1.25, 2.0] {
            regions_match_full_frame(scale);
        }
    }

    fn regions_match_full_frame(scale: f64) {
        let size = Size::new(
            (180.0 * scale).ceil() as u32,
            (130.0 * scale).ceil() as u32,
        );
        let viewport = Viewport::with_physical_size(size, scale);
        let bounds = Rectangle::with_size(viewport.logical_size());
        let background = Color::from_rgb(0.3, 0.3, 0.3);

        let mut renderer = Renderer::new(Font::default(), Pixels(16.0));
        let mut clip_mask =
            tiny_skia::Mask::new(size.width, size.height).unwrap();
        let mut draw = |damage: &[Rectangle], pixels: &mut Vec<u8>| {
            scene(&mut renderer, bounds);
            renderer.draw(
                &mut tiny_skia::PixmapMut::from_bytes(
                    pixels,
                    size.width,
                    size.height,
                )
                .unwrap(),
                &mut clip_mask,
                &viewport,
                damage,
                background,
            );
        };

        let mut full = vec![0; size.width as usize * size.height as usize * 4];
        draw(&[bounds], &mut full);

        // Scribble over the frame, then repair it one small region at a time:
        // each region is drawn on its own, at its own offset.
        let mut patched = vec![0x5a; full.len()];
        let damage: Vec<Rectangle> = (0..8)
            .flat_map(|y| {
                (0..6).map(move |x| {
                    Rectangle::new(
                        Point::new(x as f32 * 30.0, y as f32 * 17.0),
                        Size::new(13.0, 7.0),
                    )
                })
            })
            .collect();

        for region in &damage {
            draw(std::slice::from_ref(region), &mut patched);
        }
        draw(&damage, &mut patched);

        // Whatever no region covered is still scribbled over, so compare only
        // the pixels the damage reached.
        let regions =
            region::from_damage(&damage, scale as f32, size.width, size.height);
        assert!(regions.len() > 1);

        for region in regions {
            for y in region.y..region.y + region.height {
                let row = (y * size.width + region.x) as usize * 4;
                let span = row..row + region.width as usize * 4;

                assert_eq!(
                    full[span.clone()],
                    patched[span],
                    "row {y} of {region:?} at scale {scale}"
                );
            }
        }
    }
}
