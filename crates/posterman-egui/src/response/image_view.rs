use super::ResponseView;
use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions, Vec2};
use posterman_core::response_format::{ImageFormat, ResponseFormat};

/// Upper bound on decoded width/height, guarding against decompression bombs.
const MAX_DIMENSION: u32 = 8192;
/// Upper bound on decoder allocations.
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;
/// Upper bound on the rasterized SVG edge.
const MAX_SVG_EDGE: f32 = 4096.0;

/// Decoded preview of an image response body.
pub(crate) struct DecodedImage {
    pub texture: TextureHandle,
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
}

pub(crate) enum ImageState {
    Ready(Box<DecodedImage>),
    Failed(String),
}

/// Decode a raster image body into RGBA pixels plus its dimensions.
fn decode_raster(body: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(body));
    reader = reader
        .with_guessed_format()
        .map_err(|error| format!("Could not read image: {error}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| format!("Could not decode image: {error}"))?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return Err("Image has no pixels".to_owned());
    }
    Ok((decoded.to_rgba8().into_raw(), width, height))
}

/// Convert premultiplied RGBA (tiny-skia) to unmultiplied RGBA for egui.
fn unpremultiply(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    for pixel in out.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
        } else if alpha < 255 {
            for channel in &mut pixel[..3] {
                let value = (u32::from(*channel) * 255 + alpha / 2) / alpha;
                *channel = value.min(255) as u8;
            }
        }
    }
    out
}

/// Rasterize an SVG body at `scale`, returning `(rgba, pixel_w, pixel_h, logical_w, logical_h)`.
///
/// SVGs larger than [`MAX_SVG_EDGE`] are scaled down proportionally instead of cropped.
fn rasterize_svg(body: &[u8], scale: f32) -> Result<(Vec<u8>, u32, u32, u32, u32), String> {
    let options = resvg::usvg::Options::default();
    let mut resolvers = resvg::usvg::Resolvers::default();
    // Never read local files or network/UNC paths referenced by untrusted HTTP SVG responses.
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    let tree = resvg::usvg::Tree::from_data(body, &options, &resolvers)
        .map_err(|error| format!("Could not parse SVG: {error}"))?;
    let size = tree.size();
    let logical_w = size.width().ceil().max(1.0) as u32;
    let logical_h = size.height().ceil().max(1.0) as u32;
    let eff_scale = scale
        .max(1.0)
        .min(MAX_SVG_EDGE / size.width().max(1.0))
        .min(MAX_SVG_EDGE / size.height().max(1.0));
    let width = (size.width() * eff_scale).ceil().clamp(1.0, MAX_SVG_EDGE) as u32;
    let height = (size.height() * eff_scale).ceil().clamp(1.0, MAX_SVG_EDGE) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "SVG is too large to rasterize".to_owned())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(eff_scale, eff_scale),
        &mut pixmap.as_mut(),
    );
    Ok((
        unpremultiply(pixmap.data()),
        width,
        height,
        logical_w,
        logical_h,
    ))
}

/// Decode `body` for inline preview, choosing the decoder from the detected format.
pub(super) fn decode_image(
    ctx: &egui::Context,
    format: ImageFormat,
    body: &[u8],
    name: &str,
) -> ImageState {
    let decoded = match format {
        ImageFormat::Svg => {
            let scale = ctx.pixels_per_point().clamp(1.0, 4.0);
            rasterize_svg(body, scale)
        }
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Webp => {
            decode_raster(body).map(|(pixels, w, h)| (pixels, w, h, w, h))
        }
    };
    match decoded {
        Ok((pixels, pixel_w, pixel_h, logical_w, logical_h)) => {
            let image =
                ColorImage::from_rgba_unmultiplied([pixel_w as usize, pixel_h as usize], &pixels);
            ImageState::Ready(Box::new(DecodedImage {
                texture: ctx.load_texture(name.to_owned(), image, TextureOptions::LINEAR),
                width: logical_w,
                height: logical_h,
                format,
            }))
        }
        Err(error) => ImageState::Failed(error),
    }
}

/// Checkerboard background so transparent pixels stay readable in both themes.
///
/// Only the visible portion is tiled (painter clipping handles the base fill), and
/// very large previews fall back to a flat fill to keep the shape count bounded.
fn paint_checkerboard(ui: &egui::Ui, rect: egui::Rect, p: &Palette) {
    let cell = 16.0_f32;
    let (light, dark) = p.checkerboard();
    ui.painter().rect_filled(rect, 0.0, light);

    let visible = rect.intersect(ui.clip_rect());
    if !visible.is_positive() {
        return;
    }
    let columns = (visible.width() / cell).ceil() as usize;
    let rows = (visible.height() / cell).ceil() as usize;
    if columns.saturating_mul(rows) > 4096 {
        return;
    }
    let first_column = ((visible.min.x - rect.min.x) / cell).floor() as i64;
    let first_row = ((visible.min.y - rect.min.y) / cell).floor() as i64;
    for row in 0..rows {
        for column in 0..columns {
            let grid_column = first_column + column as i64;
            let grid_row = first_row + row as i64;
            if (grid_row + grid_column).rem_euclid(2) == 0 {
                continue;
            }
            let origin = egui::pos2(
                rect.min.x + grid_column as f32 * cell,
                rect.min.y + grid_row as f32 * cell,
            );
            let cell_rect = egui::Rect::from_min_size(origin, Vec2::splat(cell)).intersect(visible);
            if cell_rect.is_positive() {
                ui.painter().rect_filled(cell_rect, 0.0, dark);
            }
        }
    }
}

impl ResponseView {
    /// Decode the image body once per response, caching the texture.
    fn ensure_image(&mut self, ctx: &egui::Context) {
        let super::BodyViewState::Image(slot) = &mut self.body_view else {
            return;
        };
        if slot.is_some() {
            return;
        }
        let Some(response) = self.state.response.as_ref() else {
            return;
        };
        let ResponseFormat::Image(format) = response.format else {
            return;
        };
        let name = format!("posterman-response-image-{}", self.instance_id.value());
        *slot = Some(decode_image(ctx, format, &response.body, &name));
    }

    pub(super) fn show_image_body_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        self.ensure_image(ui.ctx());
        let super::BodyViewState::Image(Some(state)) = &self.body_view else {
            self.show_raw_body_card(ui, p);
            return;
        };
        let decoded = match state {
            ImageState::Ready(decoded) => decoded,
            ImageState::Failed(error) => {
                // Fall back to the hex/raw view with a short explanation above it.
                theme::response_card_frame(p).show(ui, |ui| {
                    theme::response_content_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                    .size(13.0)
                                    .color(p.warning),
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("No inline preview · {error}"))
                                        .small()
                                        .color(p.warning),
                                )
                                .truncate(),
                            )
                            .on_hover_text(error);
                        });
                    });
                });
                self.show_raw_body_card(ui, p);
                return;
            }
        };

        let image_size = Vec2::new(decoded.width as f32, decoded.height as f32);
        let fit = self.image_fit;
        let mut set_fit: Option<bool> = None;
        theme::response_card_frame(p).show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt(self.scoped_id("response_image"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    theme::response_content_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            theme::pill(
                                ui,
                                format!(
                                    "{} · {}×{}",
                                    decoded.format.label(),
                                    decoded.width,
                                    decoded.height
                                ),
                                p.weak,
                                p.subtle_pill_bg(),
                            );
                            let (fit_resp, actual_resp) = theme::segmented_toggle(
                                ui,
                                (icons::LAYOUT_LIST, "Fit", fit),
                                (icons::SEARCH, "1:1", !fit),
                                p,
                            );
                            if fit_resp
                                .on_hover_text("Scale the image to fit the panel")
                                .clicked()
                            {
                                set_fit = Some(true);
                            }
                            if actual_resp
                                .on_hover_text("Show the image at its native pixel size")
                                .clicked()
                            {
                                set_fit = Some(false);
                            }
                        });
                        ui.add_space(6.0);

                        let available = ui.available_width().max(80.0);
                        let displayed = if fit && image_size.x > available {
                            image_size * (available / image_size.x)
                        } else {
                            image_size
                        };
                        let (rect, _) = ui.allocate_exact_size(displayed, egui::Sense::hover());
                        paint_checkerboard(ui, rect, p);
                        ui.painter().image(
                            decoded.texture.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    });
                });
        });
        if let Some(value) = set_fit {
            self.image_fit = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiply_restores_straight_alpha() {
        // Fully transparent pixels become zeroed; opaque pixels stay untouched.
        assert_eq!(unpremultiply(&[0, 0, 0, 0]), vec![0, 0, 0, 0]);
        assert_eq!(unpremultiply(&[10, 20, 30, 255]), vec![10, 20, 30, 255]);
        // 50% alpha with half-intensity channels rounds back to full intensity.
        assert_eq!(unpremultiply(&[128, 64, 32, 128]), vec![255, 128, 64, 128]);
    }

    #[test]
    fn rasterizes_svg_and_reports_its_size() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#ff0000"/></svg>"##;
        let (pixels, width, height, logical_w, logical_h) = rasterize_svg(svg, 1.0).expect("svg");
        assert_eq!((width, height, logical_w, logical_h), (40, 20, 40, 20));
        assert_eq!(pixels.len(), 40 * 20 * 4);
        // The opaque red rectangle is not premultiplied away.
        assert_eq!(&pixels[0..4], &[255, 0, 0, 255]);

        // Oversized SVGs scale down proportionally instead of cropping.
        let wide = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8192" height="2048"><rect width="8192" height="2048" fill="#00ff00"/></svg>"##;
        let (_, pw, ph, lw, lh) = rasterize_svg(wide, 1.0).expect("wide svg");
        assert_eq!((pw, ph), (4096, 1024));
        assert_eq!((lw, lh), (8192, 2048));
    }

    #[test]
    fn invalid_bodies_report_an_error_instead_of_panicking() {
        assert!(decode_raster(b"not an image").is_err());
        assert!(rasterize_svg(b"<svg", 1.0).is_err());
        // A root node without a size falls back to the SVG default of 100×100.
        let (_, width, height, _, _) =
            rasterize_svg(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", 1.0).expect("svg");
        assert_eq!((width, height), (100, 100));
    }

    #[test]
    fn decode_image_returns_a_failed_state_for_unsupported_bodies() {
        let ctx = egui::Context::default();
        assert!(matches!(
            decode_image(&ctx, ImageFormat::Png, b"nope", "test-image"),
            ImageState::Failed(_)
        ));
    }

    #[test]
    fn svg_rasterization_does_not_load_local_image_hrefs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local_svg = dir.path().join("secret.svg");
        std::fs::write(
            &local_svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#ff0000"/></svg>"##,
        )
        .expect("write local svg");

        let href = local_svg.to_string_lossy();
        let outer = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="{href}" width="10" height="10"/></svg>"##
        );
        let (pixels, width, height, _, _) =
            rasterize_svg(outer.as_bytes(), 1.0).expect("rasterize svg");
        assert_eq!((width, height), (10, 10));
        // If `resolve_string` had loaded `secret.svg`, the pixels would be opaque red.
        assert!(
            pixels.iter().all(|&byte| byte == 0),
            "SVG <image href> must not read local files from disk"
        );
    }
}
