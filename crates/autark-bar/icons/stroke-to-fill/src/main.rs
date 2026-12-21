//! Turns Lucide's stroked icons into filled outlines, which is the one thing GTK can recolour: it paints a symbolic icon by
//! filling its shapes with the text colour and never touches a stroke. Each icon becomes one `<path>` of the same 24 x 24
//! picture, the outline of what its strokes cover.
//!
//!   cargo run --release -- <dir of Lucide's svg files> <dir to write> [name ...]
//!
//! With names, only those icons (`moon` is `moon.svg`) are made; `icons/README.md` says which release they are from.

use std::fmt::Write as _;
use std::path::Path;

use usvg::tiny_skia_path::{LineCap, LineJoin, PathSegment, Stroke};

fn number(out: &mut String, v: f32) {
    let text = format!("{v:.3}");
    out.push_str(text.trim_end_matches('0').trim_end_matches('.'));
}

fn point(out: &mut String, x: f32, y: f32) {
    number(out, x);
    out.push(' ');
    number(out, y);
}

fn outline(group: &usvg::Group, d: &mut String) {
    for node in group.children() {
        match node {
            usvg::Node::Group(inner) => outline(inner, d),
            usvg::Node::Path(path) => {
                let data = path.data().clone().transform(path.abs_transform());
                let Some(data) = data else { continue };
                if path.fill().is_some() {
                    append(d, &data);
                }
                if let Some(stroke) = path.stroke() {
                    let s = Stroke {
                        width: stroke.width().get(),
                        miter_limit: stroke.miterlimit().get(),
                        line_cap: match stroke.linecap() {
                            usvg::LineCap::Butt => LineCap::Butt,
                            usvg::LineCap::Round => LineCap::Round,
                            usvg::LineCap::Square => LineCap::Square,
                        },
                        line_join: match stroke.linejoin() {
                            usvg::LineJoin::Miter => LineJoin::Miter,
                            usvg::LineJoin::MiterClip => LineJoin::MiterClip,
                            usvg::LineJoin::Round => LineJoin::Round,
                            usvg::LineJoin::Bevel => LineJoin::Bevel,
                        },
                        dash: None,
                    };
                    if let Some(stroked) = data.stroke(&s, 16.0) {
                        append(d, &stroked);
                    }
                }
            }
            _ => {}
        }
    }
}

fn append(d: &mut String, path: &usvg::tiny_skia_path::Path) {
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => {
                d.push('M');
                point(d, p.x, p.y);
            }
            PathSegment::LineTo(p) => {
                d.push('L');
                point(d, p.x, p.y);
            }
            PathSegment::QuadTo(a, p) => {
                d.push('Q');
                point(d, a.x, a.y);
                d.push(' ');
                point(d, p.x, p.y);
            }
            PathSegment::CubicTo(a, b, p) => {
                d.push('C');
                point(d, a.x, a.y);
                d.push(' ');
                point(d, b.x, b.y);
                d.push(' ');
                point(d, p.x, p.y);
            }
            PathSegment::Close => d.push('Z'),
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [from, to, names @ ..] = args.as_slice() else {
        eprintln!("usage: stroke-to-fill <from> <to> [name ...]");
        std::process::exit(2);
    };
    let (from, to) = (Path::new(from), Path::new(to));
    std::fs::create_dir_all(to).expect("the output folder");
    let options = usvg::Options::default();
    for name in names {
        let file = format!("{name}.svg");
        let data = std::fs::read(from.join(&file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        let tree = usvg::Tree::from_data(&data, &options).unwrap_or_else(|e| panic!("{file}: {e}"));
        let mut d = String::new();
        outline(tree.root(), &mut d);
        let mut svg = String::new();
        let _ = writeln!(
            svg,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\"><path fill-rule=\"nonzero\" d=\"{d}\"/></svg>"
        );
        std::fs::write(to.join(&file), svg).expect("write");
    }
}
