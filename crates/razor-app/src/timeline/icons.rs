//! Small vector icons drawn with the painter on a 16 x 16 grid, so they stay crisp at any UI
//! scale and need no icon font.

use eframe::egui::{pos2, Color32, Painter, Pos2, Rect, Shape, Stroke};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    Select,
    TrackSelect,
    Ripple,
    Roll,
    RateStretch,
    Razor,
    Slip,
    Slide,
    Hand,
    Zoom,
    Text,
    Lock,
    Eye,
    EyeOff,
    SyncLock,
    Magnet,
    Link,
    Marker,
    Play,
    Pause,
    StepBack,
    StepForward,
    ToIn,
    ToOut,
    MarkIn,
    MarkOut,
    Loop,
    Insert,
    Overwrite,
    SafeMargins,
}

struct G {
    o: Pos2,
    k: f32,
}

impl G {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.o.x + x * self.k, self.o.y + y * self.k)
    }
    fn pts(&self, v: &[(f32, f32)]) -> Vec<Pos2> {
        v.iter().map(|(x, y)| self.p(*x, *y)).collect()
    }
}

pub fn draw(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    let k = side / 16.0;
    let g = G { o: pos2(rect.center().x - side / 2.0, rect.center().y - side / 2.0), k };
    let st = Stroke::new((1.3 * k).max(1.0), color);
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([g.p(a.0, a.1), g.p(b.0, b.1)], st);
    };
    let poly = |v: &[(f32, f32)], closed: bool| {
        let pts = g.pts(v);
        if closed {
            p.add(Shape::closed_line(pts, st));
        } else {
            p.add(Shape::line(pts, st));
        }
    };
    let fill = |v: &[(f32, f32)]| {
        p.add(Shape::convex_polygon(g.pts(v), color, Stroke::NONE));
    };
    let arrow_l = |x: f32, y: f32| {
        fill(&[(x, y), (x + 3.0, y - 2.5), (x + 3.0, y + 2.5)]);
    };
    let arrow_r = |x: f32, y: f32| {
        fill(&[(x, y), (x - 3.0, y - 2.5), (x - 3.0, y + 2.5)]);
    };
    match icon {
        Icon::Select => {
            fill(&[(4.0, 2.0), (4.0, 13.5), (7.0, 10.6), (9.6, 15.2), (11.2, 14.4), (8.7, 9.9), (12.6, 9.7)]);
        }
        Icon::TrackSelect => {
            line((2.5, 3.0), (2.5, 13.0));
            line((4.5, 8.0), (11.0, 8.0));
            arrow_r(10.0, 8.0);
            arrow_r(14.5, 8.0);
        }
        Icon::Ripple => {
            poly(&[(9.0, 2.5), (6.5, 2.5), (6.5, 13.5), (9.0, 13.5)], false);
            line((9.5, 8.0), (14.0, 8.0));
            arrow_r(14.8, 8.0);
            line((1.5, 8.0), (4.5, 8.0));
            arrow_l(1.0, 8.0);
        }
        Icon::Roll => {
            poly(&[(4.0, 2.5), (6.6, 2.5), (6.6, 13.5), (4.0, 13.5)], false);
            poly(&[(12.0, 2.5), (9.4, 2.5), (9.4, 13.5), (12.0, 13.5)], false);
            arrow_l(0.8, 8.0);
            arrow_r(15.2, 8.0);
        }
        Icon::RateStretch => {
            line((2.0, 3.0), (2.0, 13.0));
            line((14.0, 3.0), (14.0, 13.0));
            line((5.0, 8.0), (11.0, 8.0));
            arrow_l(3.5, 8.0);
            arrow_r(12.5, 8.0);
            for x in [5.5, 8.0, 10.5] {
                line((x, 4.5), (x, 5.5));
            }
        }
        Icon::Razor => {
            fill(&[(2.5, 11.0), (11.0, 2.5), (13.5, 5.0), (5.0, 13.5)]);
            let hole = Stroke::new((1.6 * k).max(1.0), Color32::from_black_alpha(200));
            p.line_segment([g.p(6.6, 9.4), g.p(9.4, 6.6)], hole);
        }
        Icon::Slip => {
            poly(&[(1.5, 3.5), (14.5, 3.5), (14.5, 12.5), (1.5, 12.5)], true);
            line((5.5, 8.0), (10.5, 8.0));
            arrow_l(3.5, 8.0);
            arrow_r(12.5, 8.0);
        }
        Icon::Slide => {
            fill(&[(5.5, 4.0), (10.5, 4.0), (10.5, 12.0), (5.5, 12.0)]);
            line((1.0, 4.0), (1.0, 12.0));
            line((15.0, 4.0), (15.0, 12.0));
            arrow_l(1.8, 8.0);
            arrow_r(14.2, 8.0);
        }
        Icon::Hand => {
            poly(&[(4.0, 8.5), (4.0, 12.0), (6.0, 14.5), (11.0, 14.5), (12.5, 11.5), (12.5, 7.0)], false);
            for (x, top) in [(5.5, 5.5), (7.5, 3.0), (9.5, 3.5), (11.5, 5.0)] {
                line((x, top), (x, 9.5));
            }
            line((4.0, 8.5), (2.5, 7.0));
        }
        Icon::Zoom => {
            p.circle_stroke(g.p(6.8, 6.8), 4.3 * k, st);
            p.line_segment([g.p(10.0, 10.0), g.p(14.5, 14.5)], Stroke::new(2.0 * k, color));
        }
        Icon::Text => {
            line((3.0, 3.0), (13.0, 3.0));
            line((8.0, 3.0), (8.0, 14.0));
            line((6.0, 14.0), (10.0, 14.0));
        }
        Icon::Lock => {
            fill(&[(3.5, 7.5), (12.5, 7.5), (12.5, 14.0), (3.5, 14.0)]);
            poly(&[(5.5, 7.5), (5.5, 4.5), (6.5, 3.0), (9.5, 3.0), (10.5, 4.5), (10.5, 7.5)], false);
        }
        Icon::Eye | Icon::EyeOff => {
            poly(&[(1.5, 8.0), (4.0, 5.0), (8.0, 3.8), (12.0, 5.0), (14.5, 8.0), (12.0, 11.0), (8.0, 12.2), (4.0, 11.0)], true);
            p.circle_filled(g.p(8.0, 8.0), 2.2 * k, color);
            if icon == Icon::EyeOff {
                p.line_segment([g.p(2.5, 14.0), g.p(13.5, 2.0)], Stroke::new(1.6 * k, color));
            }
        }
        Icon::SyncLock => {
            poly(&[(2.0, 5.0), (8.0, 5.0), (8.0, 9.5), (2.0, 9.5)], true);
            poly(&[(8.0, 6.5), (14.0, 6.5), (14.0, 11.0), (8.0, 11.0)], true);
            line((5.0, 7.3), (11.0, 8.7));
        }
        Icon::Magnet => {
            let thick = Stroke::new(2.4 * k, color);
            let u = g.pts(&[(4.0, 2.5), (4.0, 9.0), (5.2, 12.0), (8.0, 13.3), (10.8, 12.0), (12.0, 9.0), (12.0, 2.5)]);
            p.add(Shape::line(u, thick));
            p.line_segment([g.p(2.8, 3.5), g.p(5.2, 3.5)], Stroke::new(2.0 * k, Color32::from_black_alpha(160)));
            p.line_segment([g.p(10.8, 3.5), g.p(13.2, 3.5)], Stroke::new(2.0 * k, Color32::from_black_alpha(160)));
        }
        Icon::Link => {
            poly(&[(1.5, 6.0), (7.5, 6.0), (8.5, 8.0), (7.5, 10.0), (1.5, 10.0), (0.8, 8.0)], true);
            poly(&[(8.5, 6.0), (14.5, 6.0), (15.2, 8.0), (14.5, 10.0), (8.5, 10.0), (7.5, 8.0)], true);
        }
        Icon::Marker => {
            fill(&[(4.0, 2.5), (12.0, 2.5), (12.0, 10.0), (8.0, 14.0), (4.0, 10.0)]);
        }
        Icon::Play => fill(&[(4.5, 2.5), (13.5, 8.0), (4.5, 13.5)]),
        Icon::Pause => {
            fill(&[(4.0, 3.0), (7.0, 3.0), (7.0, 13.0), (4.0, 13.0)]);
            fill(&[(9.0, 3.0), (12.0, 3.0), (12.0, 13.0), (9.0, 13.0)]);
        }
        Icon::StepBack => {
            fill(&[(3.0, 3.0), (5.0, 3.0), (5.0, 13.0), (3.0, 13.0)]);
            fill(&[(13.0, 3.0), (6.0, 8.0), (13.0, 13.0)]);
        }
        Icon::StepForward => {
            fill(&[(11.0, 3.0), (13.0, 3.0), (13.0, 13.0), (11.0, 13.0)]);
            fill(&[(3.0, 3.0), (10.0, 8.0), (3.0, 13.0)]);
        }
        Icon::ToIn => {
            poly(&[(4.5, 3.0), (2.5, 3.0), (2.5, 13.0), (4.5, 13.0)], false);
            fill(&[(14.0, 3.0), (6.0, 8.0), (14.0, 13.0)]);
        }
        Icon::ToOut => {
            poly(&[(11.5, 3.0), (13.5, 3.0), (13.5, 13.0), (11.5, 13.0)], false);
            fill(&[(2.0, 3.0), (10.0, 8.0), (2.0, 13.0)]);
        }
        Icon::MarkIn => {
            let s2 = Stroke::new(2.0 * k, color);
            p.add(Shape::line(g.pts(&[(10.5, 2.5), (5.5, 2.5), (5.5, 13.5), (10.5, 13.5)]), s2));
        }
        Icon::MarkOut => {
            let s2 = Stroke::new(2.0 * k, color);
            p.add(Shape::line(g.pts(&[(5.5, 2.5), (10.5, 2.5), (10.5, 13.5), (5.5, 13.5)]), s2));
        }
        Icon::Loop => {
            poly(&[(4.0, 10.0), (2.5, 8.5), (2.5, 6.0), (4.0, 4.5), (12.0, 4.5), (13.5, 6.0), (13.5, 8.0)], false);
            fill(&[(13.5, 10.5), (11.0, 7.5), (16.0, 7.5)]);
            poly(&[(12.0, 11.5), (4.5, 11.5)], false);
        }
        Icon::Insert => {
            poly(&[(1.5, 4.0), (6.0, 4.0), (6.0, 12.0), (1.5, 12.0)], false);
            poly(&[(14.5, 4.0), (10.0, 4.0), (10.0, 12.0), (14.5, 12.0)], false);
            fill(&[(8.0, 9.5), (5.8, 2.5), (10.2, 2.5)]);
            line((8.0, 9.0), (8.0, 14.0));
        }
        Icon::Overwrite => {
            poly(&[(1.5, 6.0), (14.5, 6.0), (14.5, 13.0), (1.5, 13.0)], true);
            fill(&[(8.0, 11.0), (5.5, 2.0), (10.5, 2.0)]);
        }
        Icon::SafeMargins => {
            poly(&[(1.0, 2.5), (15.0, 2.5), (15.0, 13.5), (1.0, 13.5)], true);
            poly(&[(3.5, 4.8), (12.5, 4.8), (12.5, 11.2), (3.5, 11.2)], true);
        }
    }
}
