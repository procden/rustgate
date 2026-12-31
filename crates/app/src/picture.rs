//! A picture pasted into a terminal, which goes to the server as a file.

use std::sync::Arc;

use egui::{ColorImage, RichText, TextureHandle, vec2};

use crate::theme;

#[derive(Default)]
pub struct Picture {
    asked: Option<(Arc<ColorImage>, TextureHandle)>,
    pasted: Option<Arc<ColorImage>>,
    sent: Option<Arc<ColorImage>>,
    /// The user does not want to be asked again in this tab.
    always: bool,
}

impl Picture {
    pub fn pasted(&mut self, p: Arc<ColorImage>) { if self.always { self.sent = Some(p) } else { self.pasted = Some(p) } }

    /// A picture that the user has agreed to send.
    pub fn take_sent(&mut self) -> Option<Arc<ColorImage>> { self.sent.take() }

    /// Asks before anything leaves this computer, as a picture can show more than one thinks. Returns whether an answer was given.
    pub fn ui(&mut self, ctx: &egui::Context) -> bool {
        if let Some(p) = self.pasted.take() { let t = ctx.load_texture("pasted", p.clone(), egui::TextureOptions::LINEAR); self.asked = Some((p, t)) }
        let Some((p, t)) = &self.asked else { return false };
        let (mut yes, mut no) = (false, false);
        let modal = theme::modal(ctx, "picture").show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new("Send this picture to the server?").size(18.0).strong());
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new("It is saved there for a week, for you alone, and its path is typed into the terminal. AI agents such as Claude Code can then look at it.").weak()).wrap());
            ui.add_space(8.0);
            ui.vertical_centered(|ui| ui.add(egui::Image::new(t).max_size(vec2(480.0, 280.0)).corner_radius(6)));
            ui.add_space(8.0);
            ui.checkbox(&mut self.always, "Do not ask again in this tab");
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui.add(theme::primary("Send"));
                if ui.memory(|m| m.focused().is_none()) { r.request_focus() }
                yes = r.clicked();
                no = ui.button("Cancel").clicked();
            });
        });
        no |= modal.should_close();
        if yes { self.sent = Some(p.clone()) }
        if no { self.always = false }
        if yes || no { self.asked = None }
        yes || no
    }
}

pub fn png(p: &ColorImage) -> anyhow::Result<Vec<u8>> {
    let mut out = vec![];
    let mut e = png::Encoder::new(&mut out, p.resolution()[0] as u32, p.resolution()[1] as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    e.write_header()?.write_image_data(&p.pixels().iter().flat_map(|c| c.to_srgba_unmultiplied()).collect::<Vec<u8>>())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_every_dot() {
        let p = ColorImage::from_rgba_unmultiplied([2, 1], &[255, 0, 10, 255, 1, 2, 3, 255]);
        let mut r = png::Decoder::new(std::io::Cursor::new(png(&p).unwrap())).read_info().unwrap();
        let mut b = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut b).unwrap();
        assert_eq!(b, [255, 0, 10, 255, 1, 2, 3, 255]);
    }
}
