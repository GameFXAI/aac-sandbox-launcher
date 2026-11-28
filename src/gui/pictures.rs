//! The app's moment pictures (assets/art, made by tools/make_art.py): stills of the owner's own generated art, one per
//! kind of moment, embedded in the exe and turned into textures once. Nothing of AA Classic's art is in them.

use eframe::egui::{self, Color32, ColorImage, CornerRadius, Painter, Rect, TextureHandle, TextureOptions, pos2};

/// Every kind of moment; the shared moments of Community and Guild use the ones a duel does not.
#[allow(dead_code)]
pub struct Pictures {
    pub fog: TextureHandle,
    pub duel: TextureHandle,
    pub siege: TextureHandle,
    pub naval: TextureHandle,
    pub dawn: TextureHandle,
    pub port: TextureHandle,
    pub caravan: TextureHandle,
    pub harbor: TextureHandle,
    pub wall: TextureHandle,
    pub crest: TextureHandle,
    /// the mode chooser's two pictures (tools/make_mode_art.py, cut from the AA REPLAY art kit's arena and open-world
    /// loading screens), each in colour and in greyscale, and the arena one whole for the PTS page
    pub pts: Pair,
    pub replay: Pair,
    pub pts_wide: TextureHandle,
}

/// A picture in colour and the same in greyscale: the chooser shows the grey one and brings the colour one in.
pub struct Pair {
    pub colour: TextureHandle,
    pub grey: TextureHandle,
}

/// The greyscale of an RGB picture (Rec. 709 luma), the same size.
pub fn greyscale(img: &image::RgbImage) -> image::RgbImage {
    let mut out = img.clone();
    for p in out.pixels_mut() {
        let [r, g, b] = p.0;
        let y = (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32).round().clamp(0.0, 255.0) as u8;
        p.0 = [y, y, y];
    }
    out
}

fn load_pair(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Pair {
    let img = match image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg) {
        Ok(i) => i.to_rgb8(),
        Err(_) => image::RgbImage::from_pixel(4, 4, image::Rgb([20, 20, 24])),
    };
    let tex = |n: String, i: &image::RgbImage| ctx.load_texture(n, ColorImage::from_rgb([i.width() as usize, i.height() as usize], i.as_raw()), TextureOptions::LINEAR);
    Pair { grey: tex(format!("{name}-grey"), &greyscale(&img)), colour: tex(name.to_string(), &img) }
}

fn load(ctx: &egui::Context, name: &str, bytes: &[u8]) -> TextureHandle {
    let img = match image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg) {
        Ok(i) => i.to_rgb8(),
        // never in a build that passed its tests (the pictures are part of the exe): a dark square, not a crash
        Err(_) => image::RgbImage::from_pixel(4, 4, image::Rgb([20, 20, 24])),
    };
    let ci = ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw());
    ctx.load_texture(name, ci, TextureOptions::LINEAR)
}

macro_rules! pic {
    ($ctx:expr, $name:literal) => {
        load($ctx, $name, include_bytes!(concat!("../../assets/art/", $name, ".jpg")))
    };
}

impl Pictures {
    pub fn load(ctx: &egui::Context) -> Pictures {
        Pictures {
            fog: pic!(ctx, "moment_fog"),
            duel: pic!(ctx, "moment_duel"),
            siege: pic!(ctx, "moment_siege"),
            naval: pic!(ctx, "moment_naval"),
            dawn: pic!(ctx, "moment_dawn"),
            port: pic!(ctx, "moment_port"),
            caravan: pic!(ctx, "moment_caravan"),
            harbor: pic!(ctx, "moment_harbor"),
            wall: pic!(ctx, "moment_wall"),
            crest: pic!(ctx, "crest"),
            pts: load_pair(ctx, "mode_pts", include_bytes!("../../assets/art/mode_pts.jpg")),
            replay: load_pair(ctx, "mode_replay", include_bytes!("../../assets/art/mode_replay.jpg")),
            pts_wide: pic!(ctx, "mode_pts_wide"),
        }
    }

    /// The picture for one of the account's recordings. Today every recording is a fight between two players, so
    /// it is one of the two duel stills, the same one for the same recording every time.
    pub fn for_recording(&self, n: i32) -> &TextureHandle {
        if n.rem_euclid(2) == 0 { &self.duel } else { &self.dawn }
    }

    /// The picture for a shared moment: one of its kind's stills, the same one for the same share every time.
    pub fn for_share(&self, kind: &str, id: i64) -> &TextureHandle {
        let (a, b) = match kind {
            "siege" => (&self.siege, &self.wall),
            "naval" => (&self.naval, &self.fog),
            "trade" => (&self.caravan, &self.port),
            _ => (&self.duel, &self.dawn),
        };
        if id.rem_euclid(2) == 0 { a } else { b }
    }

    /// The welcome page's picture.
    pub fn welcome(&self) -> &TextureHandle {
        &self.fog
    }
}

/// A real picture of a recording: the game, taken by the recorder while the fight was on and kept by the server
/// (Docs/Replay/watch-together.md section 1 in the server's repo). Own recordings by their number, shared ones by the
/// share.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Thumb {
    Own(i32),
    Share(i64),
}

enum Slot {
    Asked,
    Ready(TextureHandle),
    Missing,
}

/// The real pictures fetched so far. A card asks with `get` while it draws (so `&self`); the frame loop takes what was
/// asked for and fetches it on a thread; until it is here, and when there is none, the card keeps its drawn still.
#[derive(Default)]
pub struct Thumbs {
    slots: std::cell::RefCell<std::collections::HashMap<Thumb, Slot>>,
    wanted: std::cell::RefCell<Vec<Thumb>>,
}

impl Thumbs {
    /// The real picture when it is here. `has`: the server said it has one; asked for once.
    pub fn get(&self, key: Thumb, has: bool) -> Option<TextureHandle> {
        if !has {
            return None;
        }
        let mut slots = self.slots.borrow_mut();
        match slots.get(&key) {
            Some(Slot::Ready(t)) => Some(t.clone()),
            Some(_) => None,
            None => {
                slots.insert(key, Slot::Asked);
                self.wanted.borrow_mut().push(key);
                None
            }
        }
    }

    /// What cards asked for since the last call.
    pub fn take_wanted(&self) -> Vec<Thumb> {
        std::mem::take(&mut *self.wanted.borrow_mut())
    }

    pub fn arrived(&self, ctx: &egui::Context, key: Thumb, img: Option<ColorImage>) {
        let slot = match img {
            Some(ci) => Slot::Ready(ctx.load_texture(format!("{key:?}"), ci, TextureOptions::LINEAR)),
            None => Slot::Missing,
        };
        self.slots.borrow_mut().insert(key, slot);
    }

    /// Signed out, or another account: nothing of the last one stays.
    pub fn clear(&self) {
        self.slots.borrow_mut().clear();
        self.wanted.borrow_mut().clear();
    }
}

/// A JPEG from the server as a picture to draw; None when it is not one, or bigger than any the server keeps.
pub fn decode(jpeg: &[u8]) -> Option<ColorImage> {
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?;
    if img.width() > 1024 || img.height() > 1024 {
        return None;
    }
    let rgb = img.to_rgb8();
    Some(ColorImage::from_rgb([rgb.width() as usize, rgb.height() as usize], rgb.as_raw()))
}

/// The part of a picture that fills `rect` without stretching it (the middle of it, like CSS `cover`).
pub fn cover(tex: &TextureHandle, rect: Rect) -> Rect {
    let [w, h] = tex.size();
    let (img, want) = (w as f32 / h as f32, rect.width() / rect.height());
    if want > img {
        let v = img / want;
        Rect::from_min_max(pos2(0.0, (1.0 - v) / 2.0), pos2(1.0, (1.0 + v) / 2.0))
    } else {
        let u = want / img;
        Rect::from_min_max(pos2((1.0 - u) / 2.0, 0.0), pos2((1.0 + u) / 2.0, 1.0))
    }
}

/// Draws `tex` filling `rect` (cropped, never stretched), tinted by `tint`, with rounded corners.
pub fn draw(p: &Painter, tex: &TextureHandle, rect: Rect, radius: impl Into<CornerRadius>, tint: Color32) {
    let shape = egui::epaint::RectShape::filled(rect, radius, tint).with_texture(tex.id(), cover(tex, rect));
    p.add(shape);
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_picture_in_the_exe_decodes() {
        for (name, bytes) in [
            ("moment_fog", &include_bytes!("../../assets/art/moment_fog.jpg")[..]),
            ("moment_duel", &include_bytes!("../../assets/art/moment_duel.jpg")[..]),
            ("moment_siege", &include_bytes!("../../assets/art/moment_siege.jpg")[..]),
            ("moment_naval", &include_bytes!("../../assets/art/moment_naval.jpg")[..]),
            ("moment_dawn", &include_bytes!("../../assets/art/moment_dawn.jpg")[..]),
            ("moment_port", &include_bytes!("../../assets/art/moment_port.jpg")[..]),
            ("moment_caravan", &include_bytes!("../../assets/art/moment_caravan.jpg")[..]),
            ("moment_harbor", &include_bytes!("../../assets/art/moment_harbor.jpg")[..]),
            ("moment_wall", &include_bytes!("../../assets/art/moment_wall.jpg")[..]),
            ("crest", &include_bytes!("../../assets/art/crest.jpg")[..]),
            ("mode_pts", &include_bytes!("../../assets/art/mode_pts.jpg")[..]),
            ("mode_replay", &include_bytes!("../../assets/art/mode_replay.jpg")[..]),
            ("mode_pts_wide", &include_bytes!("../../assets/art/mode_pts_wide.jpg")[..]),
        ] {
            let i = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(i.width() >= 80 && i.height() >= 80, "{name}");
        }
    }

    #[test]
    fn the_chooser_pictures_are_big_and_their_grey_has_no_colour() {
        for bytes in [&include_bytes!("../../assets/art/mode_pts.jpg")[..], &include_bytes!("../../assets/art/mode_replay.jpg")[..]] {
            let i = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg).unwrap().to_rgb8();
            // half of the window at 1.5x scale, without stretching
            assert!(i.width() >= 900 && i.height() >= 1000);
            let g = super::greyscale(&i);
            assert_eq!(g.dimensions(), i.dimensions());
            assert!(g.pixels().all(|p| p.0[0] == p.0[1] && p.0[1] == p.0[2]));
            // and the colour one has colour in it
            assert!(i.pixels().any(|p| p.0[0].abs_diff(p.0[2]) > 60));
        }
    }
}
