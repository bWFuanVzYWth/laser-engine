//! 以 FP64 解析路径拓扑。字形仅在首次登记时处理，结果与字号无关。
use crate::{Error, glyph::Piece};
use kurbo::{BezPath, Cap, Join, Shape, Stroke};
use linesweeper::topology::Topology;
use render2d::{FillRule, OutlineSegment as Edge, PathStyle};

fn path(input: &[Edge]) -> BezPath {
    let mut path = BezPath::new();
    let mut active = None;
    for edge in input {
        let pts = edge.points();
        let a = pts[0];
        let end = pts[pts.len() - 1];
        let first = match active {
            Some((start, prev)) if prev == a => start,
            _ => {
                path.move_to((a[0] as f64, a[1] as f64));
                a
            }
        };
        let p = |i: usize| (pts[i][0] as f64, pts[i][1] as f64);
        match edge {
            Edge::Line(_) => path.line_to(p(1)),
            Edge::Quadratic(_) => path.quad_to(p(1), p(2)),
            Edge::Cubic(_) => path.curve_to(p(1), p(2), p(3)),
        }
        active = if end == first {
            path.close_path();
            None
        } else {
            Some((first, end))
        };
    }
    path
}
fn append(path: &BezPath, out: &mut Vec<Piece>) {
    for seg in path.segments() {
        Piece::from_curve(seg).monotone(out);
    }
}

pub(super) fn prepare(
    input: &[Edge],
    style: PathStyle,
    scale: f32,
    out: &mut Vec<Piece>,
) -> Result<(), Error> {
    out.clear();
    if input.is_empty() {
        return Ok(());
    }
    let mut path = path(input);
    let rule = match style {
        PathStyle::Fill(rule) => rule,
        PathStyle::Stroke(width) => {
            let stroke = Stroke::new(width as f64)
                .with_caps(Cap::Round)
                .with_join(Join::Round);
            path = kurbo::stroke(
                path.iter(),
                &stroke,
                &Default::default(),
                1. / (4096. * scale as f64),
            );
            FillRule::NonZero
        }
    };
    if path.is_empty() {
        return Ok(());
    }
    // 统一屏幕绕向，正常轮廓直接保留输入控制点。
    if path.area() < 0. {
        path = path.reverse_subpaths();
    }
    let bbox = path.bounding_box();
    let extent = bbox.width().max(bbox.height());
    if extent == 0. {
        return Ok(());
    }
    let eps = (extent * 1e-9).max(bbox.x0.abs().max(bbox.y0.abs()) * 64. * f64::EPSILON);
    let topology = Topology::from_path(&path, eps).map_err(|_| Error::Invalid)?;
    if topology.has_normal_contours(()) {
        append(&path, out);
    } else {
        let contours = topology.contours(|&w| match rule {
            FillRule::NonZero => w != 0,
            FillRule::EvenOdd => w % 2 != 0,
        });
        for contour in contours.contours() {
            append(&contour.path, out);
        }
    }
    Ok(())
}
