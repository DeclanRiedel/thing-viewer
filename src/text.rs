//! Toolkit-independent document text and normalized page geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area(pub [f32; 4]);
impl Area {
    pub fn rotated(self, turns: u8) -> Self {
        let [mut x, mut y, mut w, mut h] = self.0;
        for _ in 0..turns % 4 {
            (x, y, w, h) = (1. - y - h, x, h, w);
        }
        Self([x, y, w, h])
    }
    pub fn contains(self, x: f32, y: f32) -> bool {
        let [left, top, w, h] = self.0;
        x >= left && y >= top && x <= left + w && y <= top + h
    }
}
#[derive(Clone, Debug)]
pub struct Glyph {
    pub text: String,
    pub area: Area,
}
#[derive(Clone, Debug, Default)]
pub struct PageText {
    pub glyphs: Vec<Glyph>,
}
impl PageText {
    pub fn nearest(&self, x: f32, y: f32, rotation: u8) -> Option<usize> {
        self.glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| g.area.0[2] > 0.)
            .min_by(|(_, a), (_, b)| {
                let distance = |g: &Glyph| {
                    let [l, t, w, h] = g.area.rotated(rotation).0;
                    let dx = (l - x).max(0.).max(x - l - w);
                    let dy = (t - y).max(0.).max(y - t - h);
                    dx * dx + dy * dy
                };
                distance(a).total_cmp(&distance(b))
            })
            .map(|(index, _)| index)
    }
    pub fn selected(&self, a: usize, b: usize) -> String {
        self.glyphs
            .iter()
            .skip(a.min(b))
            .take(a.abs_diff(b) + 1)
            .map(|g| g.text.as_str())
            .collect::<String>()
            .replace("\r\n", "\n")
            .replace('\r', "\n")
    }
}
#[derive(Clone, Debug)]
pub struct Hit {
    pub page: u32,
    pub areas: Vec<Area>,
}
#[derive(Clone, Debug)]
pub struct Heading {
    pub title: String,
    pub page: u32,
    pub depth: usize,
}
#[derive(Clone, Debug)]
pub enum Target {
    Page(u32),
    Uri(String),
}
#[derive(Clone, Debug)]
pub struct Link {
    pub area: Area,
    pub target: Target,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_rotates_and_selection_preserves_unicode() {
        let a = Area([0.1, 0.2, 0.3, 0.4]);
        let b = a.rotated(1).0;
        assert!((b[0] - 0.4).abs() < 0.0001 && (b[1] - 0.1).abs() < 0.0001);
        let p = PageText {
            glyphs: "aé\r\n日"
                .chars()
                .map(|c| Glyph {
                    text: c.to_string(),
                    area: a,
                })
                .collect(),
        };
        assert_eq!(p.selected(4, 1), "é\n日");
        assert_eq!(p.nearest(0.2, 0.3, 0), Some(0));
    }
}
