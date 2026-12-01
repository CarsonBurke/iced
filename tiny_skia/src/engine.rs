use crate::Primitive;
use tiny_skia::Transform;

use crate::core::renderer::Quad;
use crate::core::{
    Background, Color, Gradient, Rectangle, Size, Transformation, Vector,
};
use crate::graphics::{Image, Text};
use crate::text;

#[derive(Debug)]
pub struct Engine {
    text_pipeline: text::Pipeline,

    #[cfg(feature = "image")]
    pub(crate) raster_pipeline: crate::raster::Pipeline,
    #[cfg(feature = "svg")]
    pub(crate) vector_pipeline: crate::vector::Pipeline,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            text_pipeline: text::Pipeline::new(),
            #[cfg(feature = "image")]
            raster_pipeline: crate::raster::Pipeline::new(),
            #[cfg(feature = "svg")]
            vector_pipeline: crate::vector::Pipeline::new(),
        }
    }

    pub fn draw_quad(
        &mut self,
        quad: &Quad,
        background: &Background,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        clip_bounds: Rectangle,
    ) {
        let physical_bounds = quad.bounds * transformation;

        if !clip_bounds.intersects(&physical_bounds) {
            return;
        }

        let clip_mask = (!physical_bounds.is_within_strict(&clip_bounds)
            && !covers(clip_bounds, clip_mask))
        .then_some(clip_mask as &_);

        let transform = into_transform(transformation);

        // Make sure the border radius is not larger than the bounds
        let border_width = quad
            .border
            .width
            .min(quad.bounds.width / 2.0)
            .min(quad.bounds.height / 2.0);

        let mut fill_border_radius = <[f32; 4]>::from(quad.border.radius);
        // Offset the fill by the border width
        let path_bounds = Rectangle {
            x: quad.bounds.x + border_width,
            y: quad.bounds.y + border_width,
            width: quad.bounds.width - 2.0 * border_width,
            height: quad.bounds.height - 2.0 * border_width,
        };
        // fill border radius is the border radius minus the border width
        for radius in &mut fill_border_radius {
            *radius = (*radius - border_width / 2.0)
                .min(path_bounds.width / 2.0)
                .min(path_bounds.height / 2.0);
        }

        let path = rounded_rectangle(path_bounds, fill_border_radius);

        let shadow = quad.shadow;
        // TODO: Disabled due to graphical glitches
        // TODO(POP): This TODO existed in the pop fork, and if false was used. Evaluate if still needed
        // if shadow.color.a > 0.0 {
        if false {
            let shadow_bounds = Rectangle {
                x: quad.bounds.x + shadow.offset.x - shadow.blur_radius,
                y: quad.bounds.y + shadow.offset.y - shadow.blur_radius,
                width: quad.bounds.width + shadow.blur_radius * 2.0,
                height: quad.bounds.height + shadow.blur_radius * 2.0,
            } * transformation;

            let radii = fill_border_radius
                .into_iter()
                .map(|radius| radius * transformation.scale_factor())
                .collect::<Vec<_>>();
            let (x, y, width, height) = (
                shadow_bounds.x as u32,
                shadow_bounds.y as u32,
                shadow_bounds.width as u32,
                shadow_bounds.height as u32,
            );
            let half_width = physical_bounds.width / 2.0;
            let half_height = physical_bounds.height / 2.0;

            let colors = (y..y + height)
                .flat_map(|y| (x..x + width).map(move |x| (x as f32, y as f32)))
                .filter_map(|(x, y)| {
                    tiny_skia::Size::from_wh(half_width, half_height).map(
                        |size| {
                            let shadow_distance = rounded_box_sdf(
                                Vector::new(
                                    x - physical_bounds.position().x
                                        - (shadow.offset.x
                                            * transformation.scale_factor())
                                        - half_width,
                                    y - physical_bounds.position().y
                                        - (shadow.offset.y
                                            * transformation.scale_factor())
                                        - half_height,
                                ),
                                size,
                                &radii,
                            )
                            .max(0.0);
                            let shadow_alpha = 1.0
                                - smoothstep(
                                    -shadow.blur_radius
                                        * transformation.scale_factor(),
                                    shadow.blur_radius
                                        * transformation.scale_factor(),
                                    shadow_distance,
                                );

                            let mut color = into_color(shadow.color);
                            color.apply_opacity(shadow_alpha);

                            color.to_color_u8().premultiply()
                        },
                    )
                })
                .collect();

            if let Some(pixmap) = tiny_skia::IntSize::from_wh(width, height)
                .and_then(|size| {
                    tiny_skia::Pixmap::from_vec(
                        bytemuck::cast_vec(colors),
                        size,
                    )
                })
            {
                pixels.draw_pixmap(
                    x as i32,
                    y as i32,
                    pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::default(),
                    None,
                );
            }
        }

        let filled = match background {
            Background::Color(color) => fill_rounded_rectangle(
                pixels,
                path_bounds * transformation,
                fill_border_radius
                    .map(|radius| radius * transformation.scale_factor()),
                &tiny_skia::Paint {
                    shader: tiny_skia::Shader::SolidColor(into_color(*color)),
                    anti_alias: true,
                    ..tiny_skia::Paint::default()
                },
                clip_mask,
                clip_bounds,
            ),
            Background::Gradient(_) => false,
        };

        if !filled {
            pixels.fill_path(
                &path,
                &tiny_skia::Paint {
                    shader: match background {
                        Background::Color(color) => {
                            tiny_skia::Shader::SolidColor(into_color(*color))
                        }
                        Background::Gradient(Gradient::Linear(linear)) => {
                            let (start, end) =
                                linear.angle.to_distance(&quad.bounds);

                            let stops: Vec<tiny_skia::GradientStop> = linear
                                .stops
                                .into_iter()
                                .flatten()
                                .map(|stop| {
                                    tiny_skia::GradientStop::new(
                                        stop.offset,
                                        tiny_skia::Color::from_rgba(
                                            stop.color.b,
                                            stop.color.g,
                                            stop.color.r,
                                            stop.color.a,
                                        )
                                        .expect("Create color"),
                                    )
                                })
                                .collect();

                            tiny_skia::LinearGradient::new(
                                tiny_skia::Point {
                                    x: start.x,
                                    y: start.y,
                                },
                                tiny_skia::Point { x: end.x, y: end.y },
                                if stops.is_empty() {
                                    vec![tiny_skia::GradientStop::new(
                                        0.0,
                                        tiny_skia::Color::BLACK,
                                    )]
                                } else {
                                    stops
                                },
                                tiny_skia::SpreadMode::Pad,
                                tiny_skia::Transform::identity(),
                            )
                            .expect("Create linear gradient")
                        }
                    },
                    anti_alias: true,
                    ..tiny_skia::Paint::default()
                },
                tiny_skia::FillRule::EvenOdd,
                transform,
                clip_mask,
            );
        }

        if border_width > 0.0 {
            // Border path is offset by half the border width
            let border_bounds = Rectangle {
                x: quad.bounds.x + border_width / 2.0,
                y: quad.bounds.y + border_width / 2.0,
                width: quad.bounds.width - border_width,
                height: quad.bounds.height - border_width,
            };

            // Make sure the border radius is correct
            let mut border_radius = <[f32; 4]>::from(quad.border.radius);
            let mut is_simple_border = true;

            for radius in &mut border_radius {
                *radius = if *radius == 0.0 {
                    // Path should handle this fine
                    0.0
                } else if *radius > border_width / 2.0 {
                    *radius - border_width / 2.0
                } else {
                    is_simple_border = false;
                    0.0
                }
                .min(border_bounds.width / 2.0)
                .min(border_bounds.height / 2.0);
            }

            // Stroking a path works well in this case
            let scale = transformation.scale_factor();
            let outer_radius = border_radius.map(|radius| {
                if radius > 0.0 {
                    (radius + border_width / 2.0) * scale
                } else {
                    0.0
                }
            });
            let inner_radius = border_radius
                .map(|radius| (radius - border_width / 2.0).max(0.0) * scale);

            if is_simple_border {
                if !fill_rounded_border(
                    pixels,
                    quad.bounds * transformation,
                    outer_radius,
                    inner_radius,
                    border_width * scale,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(
                            quad.border.color,
                        )),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    clip_mask,
                    clip_bounds,
                ) {
                    let border_path =
                        rounded_rectangle(border_bounds, border_radius);

                    pixels.stroke_path(
                        &border_path,
                        &tiny_skia::Paint {
                            shader: tiny_skia::Shader::SolidColor(into_color(
                                quad.border.color,
                            )),
                            anti_alias: true,
                            ..tiny_skia::Paint::default()
                        },
                        &tiny_skia::Stroke {
                            width: border_width,
                            ..tiny_skia::Stroke::default()
                        },
                        transform,
                        clip_mask,
                    );
                }
            } else {
                // Draw corners that have too small border radii as having no border radius,
                // but mask them with the rounded rectangle with the correct border radius.
                if path_bounds.width < 1.0 || path_bounds.height < 1.0 {
                    return;
                }

                let mut temp_pixmap = tiny_skia::Pixmap::new(
                    path_bounds.width as u32,
                    path_bounds.height as u32,
                )
                .unwrap();

                let mut quad_mask = tiny_skia::Mask::new(
                    path_bounds.width as u32,
                    path_bounds.height as u32,
                )
                .unwrap();

                let zero_bounds = Rectangle {
                    x: 0.0,
                    y: 0.0,
                    width: path_bounds.width,
                    height: path_bounds.height,
                };
                let path = rounded_rectangle(zero_bounds, fill_border_radius);

                // The temporary pixmap has its own origin: only the
                // scale of the transformation applies inside it.
                let local_transform = tiny_skia::Transform::from_scale(
                    transformation.scale_factor(),
                    transformation.scale_factor(),
                );

                quad_mask.fill_path(
                    &path,
                    tiny_skia::FillRule::EvenOdd,
                    true,
                    local_transform,
                );
                let path_bounds = Rectangle {
                    x: (border_width / 2.0),
                    y: (border_width / 2.0),
                    width: path_bounds.width - border_width,
                    height: path_bounds.height - border_width,
                };

                let border_radius_path =
                    rounded_rectangle(path_bounds, border_radius);

                temp_pixmap.stroke_path(
                    &border_radius_path,
                    &tiny_skia::Paint {
                        shader: tiny_skia::Shader::SolidColor(into_color(
                            quad.border.color,
                        )),
                        anti_alias: true,
                        ..tiny_skia::Paint::default()
                    },
                    &tiny_skia::Stroke {
                        width: border_width,
                        ..tiny_skia::Stroke::default()
                    },
                    local_transform,
                    Some(&quad_mask),
                );

                pixels.draw_pixmap(
                    (quad.bounds.x) as i32,
                    (quad.bounds.y) as i32,
                    temp_pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    transform,
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_text(
        &mut self,
        text: &Text,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        clip_bounds: Rectangle,
    ) {
        match text {
            Text::Paragraph {
                paragraph,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
            } => {
                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) = clip_bounds
                    .intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                let physical_bounds =
                    Rectangle::new(*position, paragraph.min_bounds)
                        * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = match physical_bounds
                    .is_within_strict(&clip_bounds)
                    || covers(clip_bounds, clip_mask)
                {
                    true => None,
                    false => {
                        adjust_clip_mask(clip_mask, clip_bounds);
                        Some(clip_mask as &_)
                    }
                };

                self.text_pipeline.draw_paragraph(
                    paragraph,
                    *position,
                    *color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Editor {
                editor,
                position,
                color,
                clip_bounds: local_clip_bounds,
                transformation: local_transformation,
            } => {
                let transformation = transformation * *local_transformation;
                let Some(clip_bounds) = clip_bounds
                    .intersection(&(*local_clip_bounds * transformation))
                else {
                    return;
                };

                let physical_bounds =
                    Rectangle::new(*position, editor.bounds) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = match physical_bounds
                    .is_within_strict(&clip_bounds)
                    || covers(clip_bounds, clip_mask)
                {
                    true => None,
                    false => {
                        adjust_clip_mask(clip_mask, clip_bounds);
                        Some(clip_mask as &_)
                    }
                };

                self.text_pipeline.draw_editor(
                    editor,
                    *position,
                    *color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Cached {
                content,
                bounds,
                color,
                size,
                line_height,
                font,
                align_x,
                align_y,
                shaping,
                clip_bounds: local_clip_bounds,
            } => {
                let physical_bounds = *local_clip_bounds * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = match physical_bounds
                    .is_within_strict(&clip_bounds)
                    || covers(clip_bounds, clip_mask)
                {
                    true => None,
                    false => {
                        adjust_clip_mask(clip_mask, clip_bounds);
                        Some(clip_mask as &_)
                    }
                };

                self.text_pipeline.draw_cached(
                    content,
                    *bounds,
                    *color,
                    *size,
                    *line_height,
                    *font,
                    *align_x,
                    *align_y,
                    *shaping,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
            Text::Raw {
                raw,
                transformation: local_transformation,
            } => {
                let Some(buffer) = raw.buffer.upgrade() else {
                    return;
                };

                let transformation = transformation * *local_transformation;
                let (width_opt, height_opt) = buffer.size();

                let physical_bounds = Rectangle::new(
                    raw.position,
                    Size::new(
                        width_opt.unwrap_or(clip_bounds.width),
                        height_opt.unwrap_or(clip_bounds.height),
                    ),
                ) * transformation;

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds)
                    && !covers(clip_bounds, clip_mask))
                .then_some(clip_mask as &_);

                self.text_pipeline.draw_raw(
                    &buffer,
                    raw.position,
                    raw.color,
                    pixels,
                    clip_mask,
                    transformation,
                );
            }
        }
    }

    pub fn draw_primitive(
        &mut self,
        primitive: &Primitive,
        transformation: Transformation,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        clip_mask: &mut tiny_skia::Mask,
        clip_bounds: Rectangle,
    ) {
        match primitive {
            Primitive::Fill { path, paint, rule } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x(),
                        y: bounds.y(),
                        width: bounds.width(),
                        height: bounds.height(),
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds)
                    && !covers(clip_bounds, clip_mask))
                .then_some(clip_mask as &_);

                pixels.fill_path(
                    path,
                    paint,
                    *rule,
                    into_transform(transformation),
                    clip_mask,
                );
            }
            Primitive::Stroke {
                path,
                paint,
                stroke,
            } => {
                let physical_bounds = {
                    let bounds = path.bounds();

                    Rectangle {
                        x: bounds.x() - stroke.width / 2.0,
                        y: bounds.y() - stroke.width / 2.0,
                        width: bounds.width() + stroke.width,
                        height: bounds.height() + stroke.width,
                    } * transformation
                };

                if !clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&clip_bounds)
                    && !covers(clip_bounds, clip_mask))
                .then_some(clip_mask as &_);

                pixels.stroke_path(
                    path,
                    paint,
                    stroke,
                    into_transform(transformation),
                    clip_mask,
                );
            }
        }
    }

    pub fn draw_image(
        &mut self,
        image: &Image,
        _transformation: Transformation,
        _pixels: &mut tiny_skia::PixmapMut<'_>,
        _clip_mask: &mut tiny_skia::Mask,
        _clip_bounds: Rectangle,
    ) {
        match image {
            #[cfg(feature = "image")]
            Image::Raster { image, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&_clip_bounds)
                    && !covers(_clip_bounds, _clip_mask))
                .then_some(_clip_mask as &_);

                let center = physical_bounds.center();
                let radians = f32::from(image.rotation);

                let transform = Transform::default().post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.raster_pipeline.draw(
                    &image.handle,
                    image.filter_method,
                    physical_bounds,
                    image.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                    image.border_radius.into(),
                );
            }
            #[cfg(feature = "svg")]
            Image::Vector { svg, bounds, .. } => {
                let physical_bounds = *bounds * _transformation;

                if !_clip_bounds.intersects(&physical_bounds) {
                    return;
                }

                let clip_mask = (!physical_bounds.is_within(&_clip_bounds)
                    && !covers(_clip_bounds, _clip_mask))
                .then_some(_clip_mask as &_);

                let center = physical_bounds.center();
                let radians = f32::from(svg.rotation);

                let transform = tiny_skia::Transform::default().post_rotate_at(
                    radians.to_degrees(),
                    center.x,
                    center.y,
                );

                self.vector_pipeline.draw(
                    &svg.handle,
                    svg.color,
                    physical_bounds,
                    svg.opacity,
                    _pixels,
                    transform,
                    clip_mask,
                );
            }
            #[cfg(not(feature = "image"))]
            Image::Raster { .. } => {
                log::warn!(
                    "Unsupported primitive in `iced_tiny_skia`: {image:?}",
                );
            }
            #[cfg(not(feature = "svg"))]
            Image::Vector { .. } => {
                log::warn!(
                    "Unsupported primitive in `iced_tiny_skia`: {image:?}",
                );
            }
        }
    }

    pub fn trim(&mut self) {
        self.text_pipeline.trim_cache();

        #[cfg(feature = "image")]
        self.raster_pipeline.trim_cache();

        #[cfg(feature = "svg")]
        self.vector_pipeline.trim_cache();
    }
}

pub fn into_color(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(color.b, color.g, color.r, color.a)
        .expect("Convert color from iced to tiny_skia")
}

fn into_transform(transformation: Transformation) -> tiny_skia::Transform {
    let translation = transformation.translation();

    tiny_skia::Transform {
        sx: transformation.scale_factor(),
        kx: 0.0,
        ky: 0.0,
        sy: transformation.scale_factor(),
        tx: translation.x,
        ty: translation.y,
    }
}

/// Fills a rounded rectangle, given in physical pixels, without rasterizing
/// all of it as an anti-aliased path.
///
/// A path fill supersamples every scanline it covers, which for a card or a
/// row background is thousands of pixels whose coverage is plainly full. The
/// rectangle is instead cut on whole-pixel lines into straight bands, filled
/// as rectangles (anti-aliased only along their outer, fractional edges), and
/// the parts holding the rounded corners, which alone go through the path
/// rasterizer. Pieces meet on pixel boundaries, where both sides have full
/// coverage, so no seam shows.
///
/// Returns `false`, having drawn nothing, when the shape cannot be cut that
/// way (a circle, or corners too large for any straight band between them);
/// the caller then fills the whole path.
fn fill_rounded_rectangle(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    bounds: Rectangle,
    [top_left, top_right, bottom_right, bottom_left]: [f32; 4],
    paint: &tiny_skia::Paint<'_>,
    clip_mask: Option<&tiny_skia::Mask>,
    clip_bounds: Rectangle,
) -> bool {
    let (left, top) = (bounds.x, bounds.y);
    let (right, bottom) = (bounds.x + bounds.width, bounds.y + bounds.height);

    if !(bounds.width > 0.0 && bounds.height > 0.0) {
        return false;
    }

    // Cutting the straight bands to the pixels the clip mask holds, instead
    // of masking them, gives the same pixels, and lets an opaque band be
    // filled as a plain run of stores rather than blended through the mask
    // one pixel at a time.
    let size = (pixels.width(), pixels.height());
    let clip = clip_mask.map(|_| clip_lines(clip_bounds));
    let mut rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
        fill_band(pixels, paint, clip, x0, y0, x1, y1);
    };

    if top_left == 0.0
        && top_right == 0.0
        && bottom_right == 0.0
        && bottom_left == 0.0
    {
        rect(left, top, right, bottom);
        return true;
    }

    // The straight bands lie between these whole-pixel lines.
    let inner_left = (left + top_left.max(bottom_left)).ceil();
    let inner_right = (right - top_right.max(bottom_right)).floor();
    let inner_top = (top + top_left.max(top_right)).ceil();
    let inner_bottom = (bottom - bottom_left.max(bottom_right)).floor();
    let columns = inner_left < inner_right;
    let rows = inner_top < inner_bottom;

    if !columns && !rows {
        return false;
    }

    // Corners go clockwise, as in `rounded_rectangle`, so each arc bulges
    // outwards.
    let corner = |builder: &mut tiny_skia::PathBuilder,
                  (x_from, y_from): (f32, f32),
                  (x_to, y_to): (f32, f32),
                  radius: f32| {
        maybe_line_to(builder, x_from, y_from);
        if radius > 0.0 {
            arc_to(builder, x_from, y_from, x_to, y_to, radius);
        } else {
            maybe_line_to(builder, x_to, y_to);
        }
    };
    let top_left_corner = |builder: &mut tiny_skia::PathBuilder| {
        corner(
            builder,
            (left, top + top_left),
            (left + top_left, top),
            top_left,
        );
    };
    let top_right_corner = |builder: &mut tiny_skia::PathBuilder| {
        corner(
            builder,
            (right - top_right, top),
            (right, top + top_right),
            top_right,
        );
    };
    let bottom_right_corner = |builder: &mut tiny_skia::PathBuilder| {
        corner(
            builder,
            (right, bottom - bottom_right),
            (right - bottom_right, bottom),
            bottom_right,
        );
    };
    let bottom_left_corner = |builder: &mut tiny_skia::PathBuilder| {
        corner(
            builder,
            (left + bottom_left, bottom),
            (left, bottom - bottom_left),
            bottom_left,
        );
    };

    // Each piece lies within the box of its two corners given first. Building
    // its arcs is the costly part of a piece, and is wasted on one the pixmap
    // leaves out, as most damage regions a card is cut into do.
    let mut pieces = Vec::with_capacity(4);
    let mut piece = |(x0, y0): (f32, f32),
                     (x1, y1): (f32, f32),
                     start: (f32, f32),
                     draw: &dyn Fn(&mut tiny_skia::PathBuilder),
                     end: &[(f32, f32)]| {
        if !tiny_skia::Rect::from_ltrb(x0, y0, x1, y1)
            .is_some_and(|bounds| reaches(size, bounds))
        {
            return;
        }

        let mut builder = tiny_skia::PathBuilder::new();
        builder.move_to(start.0, start.1);
        draw(&mut builder);
        for &(x, y) in end {
            maybe_line_to(&mut builder, x, y);
        }
        builder.close();
        if let Some(path) = builder.finish() {
            pieces.push(path);
        }
    };

    if columns && rows {
        rect(inner_left, top, inner_right, bottom);
        rect(left, inner_top, inner_left, inner_bottom);
        rect(inner_right, inner_top, right, inner_bottom);
        piece(
            (left, top),
            (inner_left, inner_top),
            (left, inner_top),
            &top_left_corner,
            &[(inner_left, top), (inner_left, inner_top)],
        );
        piece(
            (inner_right, top),
            (right, inner_top),
            (inner_right, top),
            &top_right_corner,
            &[(right, inner_top), (inner_right, inner_top)],
        );
        piece(
            (inner_right, inner_bottom),
            (right, bottom),
            (right, inner_bottom),
            &bottom_right_corner,
            &[(inner_right, bottom), (inner_right, inner_bottom)],
        );
        piece(
            (left, inner_bottom),
            (inner_left, bottom),
            (inner_left, bottom),
            &bottom_left_corner,
            &[(left, inner_bottom), (inner_left, inner_bottom)],
        );
    } else if columns {
        // A pill lying down: a straight middle and two round caps.
        rect(inner_left, top, inner_right, bottom);
        piece(
            (left, top),
            (inner_left, bottom),
            (inner_left, bottom),
            &|builder| {
                bottom_left_corner(builder);
                top_left_corner(builder);
            },
            &[(inner_left, top)],
        );
        piece(
            (inner_right, top),
            (right, bottom),
            (inner_right, top),
            &|builder| {
                top_right_corner(builder);
                bottom_right_corner(builder);
            },
            &[(inner_right, bottom)],
        );
    } else {
        // A pill standing up.
        rect(left, inner_top, right, inner_bottom);
        piece(
            (left, top),
            (right, inner_top),
            (left, inner_top),
            &|builder| {
                top_left_corner(builder);
                top_right_corner(builder);
            },
            &[(right, inner_top)],
        );
        piece(
            (left, inner_bottom),
            (right, bottom),
            (right, inner_bottom),
            &|builder| {
                bottom_right_corner(builder);
                bottom_left_corner(builder);
            },
            &[(left, inner_bottom)],
        );
    }

    for path in &pieces {
        pixels.fill_path(
            path,
            paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            piece_mask(path, clip, clip_mask),
        );
    }

    true
}

/// Fills the border of a rounded rectangle, given in physical pixels, the
/// way [`fill_rounded_rectangle`] fills its background: straight bands cut
/// on whole-pixel lines, filled as rectangles, and four corner pieces, which
/// alone go through the path rasterizer.
///
/// The border is the ring between the outline, with `outer` radii, and the
/// outline inset by `width`, with `inner` radii: what stroking the outline
/// inset by half the width would cover.
///
/// Keeping every curve in a small piece of its own also keeps a frame drawn
/// in parts identical to one drawn whole. tiny-skia subdivides the curves of
/// a path differently when the path crosses the edge of the pixmap, so a
/// border stroked as one path would shade its corners differently whenever a
/// damage region cut it anywhere.
///
/// Returns `false`, having drawn nothing, when there is no straight band
/// between the corners on some side; the caller then strokes the outline.
fn fill_rounded_border(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    bounds: Rectangle,
    outer: [f32; 4],
    inner: [f32; 4],
    width: f32,
    paint: &tiny_skia::Paint<'_>,
    clip_mask: Option<&tiny_skia::Mask>,
    clip_bounds: Rectangle,
) -> bool {
    let (left, top) = (bounds.x, bounds.y);
    let (right, bottom) = (bounds.x + bounds.width, bounds.y + bounds.height);
    let [top_left, top_right, bottom_right, bottom_left] = outer;
    let [
        inner_top_left,
        inner_top_right,
        inner_bottom_right,
        inner_bottom_left,
    ] = inner;

    if !(width > 0.0
        && bounds.width > 2.0 * width
        && bounds.height > 2.0 * width)
    {
        return false;
    }

    // The bands lie between these whole-pixel lines.
    let inner_left = (left + top_left.max(bottom_left).max(width)).ceil();
    let inner_right = (right - top_right.max(bottom_right).max(width)).floor();
    let inner_top = (top + top_left.max(top_right).max(width)).ceil();
    let inner_bottom =
        (bottom - bottom_left.max(bottom_right).max(width)).floor();

    if inner_left >= inner_right || inner_top >= inner_bottom {
        return false;
    }

    let size = (pixels.width(), pixels.height());
    let clip = clip_mask.map(|_| clip_lines(clip_bounds));
    let mut rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
        fill_band(pixels, paint, clip, x0, y0, x1, y1);
    };

    rect(inner_left, top, inner_right, top + width);
    rect(inner_left, bottom - width, inner_right, bottom);
    rect(left, inner_top, left + width, inner_bottom);
    rect(right - width, inner_top, right, inner_bottom);

    // Each corner piece is the corner of the outline, less the corner of the
    // inset outline: two clockwise contours, filled even-odd.
    let contour = |builder: &mut tiny_skia::PathBuilder,
                       start: (f32, f32),
                       (x_from, y_from): (f32, f32),
                       (x_to, y_to): (f32, f32),
                       radius: f32,
                       end: [(f32, f32); 2]| {
        builder.move_to(start.0, start.1);
        maybe_line_to(builder, x_from, y_from);
        if radius > 0.0 {
            arc_to(builder, x_from, y_from, x_to, y_to, radius);
        } else {
            maybe_line_to(builder, x_to, y_to);
        }
        for (x, y) in end {
            maybe_line_to(builder, x, y);
        }
        builder.close();
    };

    let (in_left, in_top) = (left + width, top + width);
    let (in_right, in_bottom) = (right - width, bottom - width);
    let mut pieces = Vec::with_capacity(4);

    for corner in 0..4 {
        // As for a background, skip building a corner the pixmap leaves out.
        let (x0, y0, x1, y1) = match corner {
            0 => (left, top, inner_left, inner_top),
            1 => (inner_right, top, right, inner_top),
            2 => (inner_right, inner_bottom, right, bottom),
            _ => (left, inner_bottom, inner_left, bottom),
        };

        if !tiny_skia::Rect::from_ltrb(x0, y0, x1, y1)
            .is_some_and(|bounds| reaches(size, bounds))
        {
            continue;
        }

        let mut builder = tiny_skia::PathBuilder::new();

        match corner {
            0 => {
                let (r, ri) = (top_left, inner_top_left);
                contour(
                    &mut builder,
                    (left, inner_top),
                    (left, top + r),
                    (left + r, top),
                    r,
                    [(inner_left, top), (inner_left, inner_top)],
                );
                contour(
                    &mut builder,
                    (in_left, inner_top),
                    (in_left, in_top + ri),
                    (in_left + ri, in_top),
                    ri,
                    [(inner_left, in_top), (inner_left, inner_top)],
                );
            }
            1 => {
                let (r, ri) = (top_right, inner_top_right);
                contour(
                    &mut builder,
                    (inner_right, top),
                    (right - r, top),
                    (right, top + r),
                    r,
                    [(right, inner_top), (inner_right, inner_top)],
                );
                contour(
                    &mut builder,
                    (inner_right, in_top),
                    (in_right - ri, in_top),
                    (in_right, in_top + ri),
                    ri,
                    [(in_right, inner_top), (inner_right, inner_top)],
                );
            }
            2 => {
                let (r, ri) = (bottom_right, inner_bottom_right);
                contour(
                    &mut builder,
                    (right, inner_bottom),
                    (right, bottom - r),
                    (right - r, bottom),
                    r,
                    [(inner_right, bottom), (inner_right, inner_bottom)],
                );
                contour(
                    &mut builder,
                    (in_right, inner_bottom),
                    (in_right, in_bottom - ri),
                    (in_right - ri, in_bottom),
                    ri,
                    [(inner_right, in_bottom), (inner_right, inner_bottom)],
                );
            }
            _ => {
                let (r, ri) = (bottom_left, inner_bottom_left);
                contour(
                    &mut builder,
                    (inner_left, bottom),
                    (left + r, bottom),
                    (left, bottom - r),
                    r,
                    [(left, inner_bottom), (inner_left, inner_bottom)],
                );
                contour(
                    &mut builder,
                    (inner_left, in_bottom),
                    (in_left + ri, in_bottom),
                    (in_left, in_bottom - ri),
                    ri,
                    [(in_left, inner_bottom), (inner_left, inner_bottom)],
                );
            }
        }

        if let Some(path) = builder.finish() {
            pieces.push(path);
        }
    }

    for path in &pieces {
        pixels.fill_path(
            path,
            paint,
            tiny_skia::FillRule::EvenOdd,
            Transform::identity(),
            piece_mask(path, clip, clip_mask),
        );
    }

    true
}

/// The clip mask a curved piece is filled through: none when the piece lies
/// wholly inside the clip, `clip_mask` otherwise.
///
/// tiny-skia shades through a mask with a different pipeline, a level off
/// here and there. Whether a layer's mask is in use depends on whether the
/// layer covers the pixmap, which differs between a full frame and a damage
/// region; whether a piece lies inside the clip does not, so deciding by the
/// piece shades it alike in both.
fn piece_mask<'a>(
    path: &tiny_skia::Path,
    clip: Option<(f32, f32, f32, f32)>,
    clip_mask: Option<&'a tiny_skia::Mask>,
) -> Option<&'a tiny_skia::Mask> {
    let (left, top, right, bottom) = clip?;
    let bounds = path.bounds();

    let inside = bounds.left() - 1.0 >= left
        && bounds.top() - 1.0 >= top
        && bounds.right() + 1.0 <= right
        && bounds.bottom() + 1.0 <= bottom;

    if inside { None } else { clip_mask }
}

/// Whether a shape within `bounds` may shade any pixel of a pixmap of `size`.
///
/// tiny-skia sets up a whole raster pipeline for a path before it finds the
/// path misses the pixmap, so a corner piece of a card is worth skipping in
/// every damage region that leaves the corner out. A pixel of margin keeps
/// the anti-aliased fringe.
fn reaches((width, height): (u32, u32), bounds: tiny_skia::Rect) -> bool {
    bounds.right() > -1.0
        && bounds.bottom() > -1.0
        && bounds.left() < width as f32 + 1.0
        && bounds.top() < height as f32 + 1.0
}

/// The pixels a rectangular clip mask for `clip_bounds` holds, as whole-pixel
/// lines: the mask is `clip_bounds` rasterized without anti-aliasing, which
/// keeps the pixels whose centres it holds.
fn clip_lines(clip_bounds: Rectangle) -> (f32, f32, f32, f32) {
    let snap = |at: f32| (at - 0.5).ceil();

    (
        snap(clip_bounds.x),
        snap(clip_bounds.y),
        snap(clip_bounds.x + clip_bounds.width),
        snap(clip_bounds.y + clip_bounds.height),
    )
}

/// Fills a rectangle, cut to `clip` geometrically rather than through a
/// mask, so an opaque band is a plain run of stores.
///
/// The rectangle is filled as up to nine pieces split on whole-pixel lines:
/// its fractional edges and corners, at most a pixel thick, and its whole
/// pixels. tiny-skia shades a rectangle one pixel thick slightly differently
/// from the edge of a thicker one, so a band cut by the edge of the pixmap
/// would come out a shade off where it was cut. Split this way, every piece
/// keeps its shape however a damage region cuts it.
fn fill_band(
    pixels: &mut tiny_skia::PixmapMut<'_>,
    paint: &tiny_skia::Paint<'_>,
    clip: Option<(f32, f32, f32, f32)>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
) {
    // The edges of the pixmap are whole-pixel lines too. tiny-skia sets up a
    // whole raster pipeline for a rectangle before it finds that the
    // rectangle misses the pixmap, which, for a card cut into a damage
    // region at a time, would be most of the bands it is cut into.
    let (left, top, right, bottom) = clip.unwrap_or((
        0.0,
        0.0,
        pixels.width() as f32,
        pixels.height() as f32,
    ));
    let (x0, y0, x1, y1) = (
        x0.max(left).max(0.0),
        y0.max(top).max(0.0),
        x1.min(right).min(pixels.width() as f32),
        y1.min(bottom).min(pixels.height() as f32),
    );

    if !(x0 < x1 && y0 < y1) {
        return;
    }

    let lines = |from: f32, to: f32| {
        let (inner_from, inner_to) = (from.ceil(), to.floor());

        if inner_from < inner_to {
            [from, inner_from, inner_to, to]
        } else {
            // Within one pixel, or across a single pixel line.
            let middle = inner_from.min(to);
            [from, middle, middle, to]
        }
    };

    let xs = lines(x0, x1);
    let ys = lines(y0, y1);

    for (top, bottom) in ys.into_iter().zip(ys.into_iter().skip(1)) {
        for (left, right) in xs.into_iter().zip(xs.into_iter().skip(1)) {
            if let Some(rect) =
                tiny_skia::Rect::from_ltrb(left, top, right, bottom)
            {
                pixels.fill_rect(rect, paint, Transform::identity(), None);
            }
        }
    }
}

fn rounded_rectangle(
    bounds: Rectangle,
    border_radius: [f32; 4],
) -> tiny_skia::Path {
    let [top_left, top_right, bottom_right, bottom_left] = border_radius;

    if top_left == 0.0
        && top_right == 0.0
        && bottom_right == 0.0
        && bottom_left == 0.0
    {
        return tiny_skia::PathBuilder::from_rect(
            tiny_skia::Rect::from_xywh(
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
            )
            .expect("Build quad rectangle"),
        );
    }

    if top_left == top_right
        && top_left == bottom_right
        && top_left == bottom_left
        && top_left == bounds.width / 2.0
        && top_left == bounds.height / 2.0
    {
        return tiny_skia::PathBuilder::from_circle(
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
            top_left,
        )
        .expect("Build circle path");
    }

    let mut builder = tiny_skia::PathBuilder::new();

    builder.move_to(bounds.x + top_left, bounds.y);
    builder.line_to(bounds.x + bounds.width - top_right, bounds.y);

    if top_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width - top_right,
            bounds.y,
            bounds.x + bounds.width,
            bounds.y + top_right,
            top_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bounds.width,
        bounds.y + bounds.height - bottom_right,
    );

    if bottom_right > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bounds.width,
            bounds.y + bounds.height - bottom_right,
            bounds.x + bounds.width - bottom_right,
            bounds.y + bounds.height,
            bottom_right,
        );
    }

    maybe_line_to(
        &mut builder,
        bounds.x + bottom_left,
        bounds.y + bounds.height,
    );

    if bottom_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x + bottom_left,
            bounds.y + bounds.height,
            bounds.x,
            bounds.y + bounds.height - bottom_left,
            bottom_left,
        );
    }

    maybe_line_to(&mut builder, bounds.x, bounds.y + top_left);

    if top_left > 0.0 {
        arc_to(
            &mut builder,
            bounds.x,
            bounds.y + top_left,
            bounds.x + top_left,
            bounds.y,
            top_left,
        );
    }

    builder.finish().expect("Build rounded rectangle path")
}

fn maybe_line_to(path: &mut tiny_skia::PathBuilder, x: f32, y: f32) {
    if path.last_point() != Some(tiny_skia::Point { x, y }) {
        path.line_to(x, y);
    }
}

fn arc_to(
    path: &mut tiny_skia::PathBuilder,
    x_from: f32,
    y_from: f32,
    x_to: f32,
    y_to: f32,
    radius: f32,
) {
    let svg_arc = kurbo::SvgArc {
        from: kurbo::Point::new(f64::from(x_from), f64::from(y_from)),
        to: kurbo::Point::new(f64::from(x_to), f64::from(y_to)),
        radii: kurbo::Vec2::new(f64::from(radius), f64::from(radius)),
        x_rotation: 0.0,
        large_arc: false,
        sweep: true,
    };

    match kurbo::Arc::from_svg_arc(&svg_arc) {
        Some(arc) => {
            arc.to_cubic_beziers(0.1, |p1, p2, p| {
                path.cubic_to(
                    p1.x as f32,
                    p1.y as f32,
                    p2.x as f32,
                    p2.y as f32,
                    p.x as f32,
                    p.y as f32,
                );
            });
        }
        None => {
            path.line_to(x_to, y_to);
        }
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let x = ((x - a) / (b - a)).clamp(0.0, 1.0);

    x * x * (3.0 - 2.0 * x)
}

fn rounded_box_sdf(
    to_center: Vector,
    size: tiny_skia::Size,
    radii: &[f32],
) -> f32 {
    let radius = match (to_center.x > 0.0, to_center.y > 0.0) {
        (true, true) => radii[2],
        (true, false) => radii[1],
        (false, true) => radii[3],
        (false, false) => radii[0],
    };

    let x = (to_center.x.abs() - size.width() + radius).max(0.0);
    let y = (to_center.y.abs() - size.height() + radius).max(0.0);

    (x.powf(2.0) + y.powf(2.0)).sqrt() - radius
}

/// Whether `clip_bounds` holds the whole pixmap that `clip_mask` was made for.
/// The pixmap's own edges clip a draw to it, so no mask is needed; and drawing
/// without one blends the same pixels a full frame does, where a mask would
/// round some of them differently.
pub fn covers(clip_bounds: Rectangle, clip_mask: &tiny_skia::Mask) -> bool {
    clip_bounds.x <= 0.0
        && clip_bounds.y <= 0.0
        && clip_bounds.x + clip_bounds.width >= clip_mask.width() as f32
        && clip_bounds.y + clip_bounds.height >= clip_mask.height() as f32
}

pub fn adjust_clip_mask(clip_mask: &mut tiny_skia::Mask, bounds: Rectangle) {
    clip_mask.clear();

    let path = {
        let mut builder = tiny_skia::PathBuilder::new();
        builder.push_rect(
            tiny_skia::Rect::from_xywh(
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
            )
            .unwrap(),
        );

        builder.finish().unwrap()
    };

    clip_mask.fill_path(
        &path,
        tiny_skia::FillRule::EvenOdd,
        false,
        tiny_skia::Transform::default(),
    );
}
