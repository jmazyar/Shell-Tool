//! The colors of terminals and of code.

use eframe::egui::Color32;
use shell_core::screen::alacritty_terminal::term::color::Colors;
use shell_core::screen::alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

#[derive(Clone)]
pub struct Scheme {
    pub background: Color32,
    pub foreground: Color32,
    pub cursor: Color32,
    pub selection: Color32,
    sixteen: [Color32; 16],
}

const fn c(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub static DARK: Scheme = Scheme {
    background: c(0x16181d),
    foreground: c(0xd7dae0),
    cursor: c(0x5ba4ee),
    selection: c(0x2f4a6d),
    sixteen: [
        c(0x2b2f38),
        c(0xe5606b),
        c(0x8cc570),
        c(0xe3b562),
        c(0x5ba4ee),
        c(0xc67bdc),
        c(0x4fb8c4),
        c(0xc5c9d1),
        c(0x6b7280),
        c(0xff7b86),
        c(0xa6e087),
        c(0xffd07a),
        c(0x7dbcff),
        c(0xdd97f0),
        c(0x6fd6e2),
        c(0xffffff),
    ],
};

pub static LIGHT: Scheme = Scheme {
    background: c(0xfdfdfd),
    foreground: c(0x2a2e37),
    cursor: c(0x2478d4),
    selection: c(0xbcdcfa),
    sixteen: [
        c(0x2a2e37),
        c(0xc4303c),
        c(0x3d8a28),
        c(0x97690a),
        c(0x1f6bc0),
        c(0x9636b0),
        c(0x0f7f8c),
        c(0x8b919c),
        c(0x5d6470),
        c(0xd9414d),
        c(0x4c9c35),
        c(0xa97814),
        c(0x2f7fd8),
        c(0xab4cc5),
        c(0x1c93a1),
        c(0x4a4f59),
    ],
};

pub fn rgb(color: Color32) -> Rgb {
    Rgb {
        r: color.r(),
        g: color.g(),
        b: color.b(),
    }
}

impl Scheme {
    /// The color to draw. Bold text has the brighter ones.
    pub fn of(&self, color: Color, bold: bool, own: &Colors) -> Color32 {
        let from = |rgb: Rgb| Color32::from_rgb(rgb.r, rgb.g, rgb.b);
        let index = match color {
            Color::Spec(rgb) => return from(rgb),
            Color::Indexed(index) => usize::from(index),
            Color::Named(name) => name as usize,
        };
        let index = if bold && index < 8 { index + 8 } else { index };
        if let Some(rgb) = own[index] {
            return from(rgb);
        }
        match index {
            0..16 => self.sixteen[index],
            16..232 => {
                let part = |n: usize| if n == 0 { 0 } else { 55 + 40 * n as u8 };
                let n = index - 16;
                Color32::from_rgb(part(n / 36), part(n / 6 % 6), part(n % 6))
            }
            232..256 => Color32::from_gray(8 + 10 * (index - 232) as u8),
            n if n == NamedColor::Background as usize => self.background,
            n if n == NamedColor::Cursor as usize => self.cursor,
            n if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&n) => {
                self.sixteen[n - NamedColor::DimBlack as usize].gamma_multiply(0.7)
            }
            _ => self.foreground,
        }
    }
}
