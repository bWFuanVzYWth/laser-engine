//! 仅当每个 Mitchell 支撑子区都能用一字图层掩码描述时，整块交给设备排列。
//! 依据裁剪后的真实边判定，保留张成相邻扫描块所需的所有边。
use crate::{
    Error, Frame2d, Instance,
    jump_curve::{Curve, Edge, SCALE},
    jump_sweep::Rgba,
};

fn rectangle(layer: &[Edge]) -> Option<[f64; 4]> {
    let [a, b] = layer else { return None };
    if a.start != b.start || a.end != b.end || a.winding != -b.winding {
        return None;
    }
    let x = a.curve.wall()?;
    let z = b.curve.wall()?;
    Some([
        x.min(z),
        a.start as f64 / SCALE,
        x.max(z),
        a.end as f64 / SCALE,
    ])
}

fn bounds(layer: &[Edge]) -> [f64; 4] {
    let mut l = f64::INFINITY;
    let mut t = i64::MAX;
    let mut r = f64::NEG_INFINITY;
    let mut b = i64::MIN;
    for e in layer {
        let (a, z) = match e.curve {
            Curve::Bezier(p) => {
                let mut range = p.bounds(0);
                for pt in p.points.iter().take(p.degree).skip(1) {
                    range.0 = range.0.min(pt[0]);
                    range.1 = range.1.max(pt[0]);
                }
                range
            }
            Curve::Arc([x, _], radius, _) => (x - radius.abs(), x + radius.abs()),
        };
        l = l.min(a);
        r = r.max(z);
        t = t.min(e.start);
        b = b.max(e.end);
    }
    [l, t as f64 / SCALE, r, b as f64 / SCALE]
}
#[derive(Default)]
struct Tile {
    blocked: bool,
    refs: Vec<u32>,
}
#[derive(Default)]
pub(super) struct Rectangles {
    owned: Vec<bool>,
}
impl Rectangles {
    pub(super) fn owns(&self, id: usize) -> bool {
        self.owned.get(id).copied().unwrap_or(false)
    }
    pub(super) fn extract(
        f: &mut Frame2d,
        edges: &mut Vec<Edge>,
        colors: &[Rgba],
        extent: [u32; 2],
    ) -> Result<Self, Error> {
        let [cols, rows] = extent.map(|x| x.div_ceil(16) as usize);
        let Some(n) = cols.checked_mul(rows) else {
            return Ok(Self::default());
        };
        // 不为稀疏输入或大量全屏叠加展开稠密的图层×块表。
        if n == 0
            || edges.len() > u32::MAX as usize
            || n > edges.len() * 4
            || n > crate::MAX_BUFFER_BYTES / 2048
        {
            return Ok(Self::default());
        }
        // 16 像素矩形含两侧滤波支撑至多触及 3×3 块。稠密目录的开销
        // 必须由候选矩形本身承担，不能因无关曲线多就触发分配和全场景分桶。
        if edges
            .chunk_by(|a, b| a.layer == b.layer)
            .filter(|g| rectangle(g).is_some_and(|[l, t, r, b]| r - l <= 16. && b - t <= 16.))
            .nth(n.div_ceil(9) - 1)
            .is_none()
        {
            return Ok(Self::default());
        }
        // 只对候选图层做线性工作，预算不足时尚未发布任何实例。
        let mut budget = edges.len() * 4;
        let mut tiles: Vec<Tile> = (0..n).map(|_| Tile::default()).collect();
        let mut background = [0.; 4];
        let mut transfer = vec![false; colors.len()];
        // 分区前最多暂存 512 个候选，超出的整个块继续参加原扫描。
        let mut start = 0;
        for (index, layer) in edges.chunk_by(|a, b| a.layer == b.layer).enumerate() {
            let first = start;
            start += layer.len();
            let id = layer[0].layer;
            let rect = rectangle(layer);
            let [l, t, r, b] = rect.unwrap_or_else(|| bounds(layer));
            let sdr = colors[id].iter().all(|x| (0.0..=1.).contains(x));
            if index == 0
                && rect.is_some()
                && sdr
                && l == 0.
                && t == 0.
                && r == extent[0] as f64
                && b == extent[1] as f64
            {
                background = colors[id].map(|c| c as f32);
                continue;
            }
            let left = ((l - 1.5) / 16.) as usize;
            let top = ((t - 1.5) / 16.) as usize;
            let right = ((((r + 1.5) / 16.).ceil()) as usize).min(cols);
            let bottom = ((((b + 1.5) / 16.).ceil()) as usize).min(rows);
            if left >= right || top >= bottom {
                continue;
            }
            let Some(next) = budget.checked_sub((right - left) * (bottom - top)) else {
                return Ok(Self::default());
            };
            budget = next;
            let allowed = rect.is_some() && sdr && r - l <= 16. && b - t <= 16.;
            transfer[id] = allowed;
            for y in top..bottom {
                for tile in &mut tiles[y * cols + left..y * cols + right] {
                    if !allowed || tile.refs.len() == 512 {
                        tile.blocked = true;
                    }
                    if tile.blocked {
                        transfer[id] = false;
                    } else {
                        tile.refs.push(first as u32);
                    }
                }
            }
        }
        // 每次只保留一块的子区索引。各子区按原画序追加，引用块内唯一的坐标与颜色。
        let mut bins = [[0u16; 32]; 64];
        let mut owned = vec![false; n];
        for (i, tile) in tiles.into_iter().enumerate() {
            if tile.refs.is_empty() {
                continue;
            }
            let x = ((i % cols) * 16) as f64;
            let y = ((i / cols) * 16) as f64;
            let dense = tile.refs.len() > 32;
            let mut counts = [0u8; 64];
            if tile.blocked
                || (dense && !partition(&tile.refs, edges, x, y, extent, &mut bins, &mut counts))
            {
                // 任何扫描块依赖此层，就保留整层。GPU 只写拥有完整支撑域的块。
                for j in tile.refs {
                    transfer[edges[j as usize].layer] = false;
                }
                continue;
            }
            owned[i] = true;
            let extra = if dense {
                64 + counts
                    .iter()
                    .map(|&n| usize::from(n).div_ceil(2))
                    .sum::<usize>()
            } else {
                0
            };
            let table = f.words.len();
            crate::check_len::<Instance>(f.instances.len() + 1)?;
            crate::check_len::<u32>(table + 1 + 8 * tile.refs.len() + extra)?;
            f.words.push(tile.refs.len() as u32);
            for &first in &tile.refs {
                let j = first as usize;
                let [l, t, r, b] = rectangle(&edges[j..j + 2]).unwrap();
                f.words
                    .extend([l - x, t - y, r - x, b - y].map(|v| (v as f32).to_bits()));
                f.words
                    .extend(colors[edges[j].layer].map(|v| (v as f32).to_bits()));
            }
            if dense {
                // 相对目录起点至多 64 + 64×16 字。高 16 位为长度，尾项补零。
                let base = f.words.len();
                f.words.resize(base + 64, 0);
                for (k, &len) in counts.iter().enumerate() {
                    f.words[base + k] = ((len as u32) << 16) | (f.words.len() - base) as u32;
                    for pair in bins[k][..len as usize].chunks(2) {
                        f.words.push(
                            u32::from(pair[0]) | (u32::from(*pair.get(1).unwrap_or(&0)) << 16),
                        );
                    }
                }
            }
            f.instances.push(Instance {
                rect: [x as f32, y as f32, 16., 0.],
                color: background,
                params: [5., f32::from_bits(table as u32), 0., 0.],
            });
            f.tiles.data.extend([x as u32, y as u32, 0, 0]);
            f.jump_stats.rect_refs += tile.refs.len();
        }
        f.jump_stats.rect_tiles = f.instances.len();
        f.jump_stats.rect_layers = transfer.iter().filter(|&&v| v).count();
        edges.retain(|e| !transfer[e.layer]);
        Ok(Self { owned })
    }
}

// 每个 8×8 工作组的 44×44 子格分成 4×4 份。相邻工作组的支撑域有重叠。
fn partition(
    refs: &[u32],
    edges: &[Edge],
    x: f64,
    y: f64,
    extent: [u32; 2],
    bins: &mut [[u16; 32]; 64],
    counts: &mut [u8; 64],
) -> bool {
    for (index, &id) in refs.iter().enumerate() {
        let [l, t, r, b] = rectangle(&edges[id as usize..id as usize + 2]).unwrap();
        let hits = |lo: f64, hi: f64, base: f64, limit: u32| {
            let mut mask = 0u32;
            for (k, off) in [-1.5, 1.25, 4., 6.75, 6.5, 9.25, 12., 14.75]
                .into_iter()
                .enumerate()
            {
                let start = (base + off).min(limit as f64 - 0.25);
                if lo < base + off + 2.75 && hi > start {
                    mask |= 1 << k;
                }
            }
            mask
        };
        let mx = hits(l, r, x, extent[0]);
        let mut my = hits(t, b, y, extent[1]);
        while my != 0 {
            let iy = my.trailing_zeros();
            my &= my - 1;
            let mut bits = mx;
            while bits != 0 {
                let ix = bits.trailing_zeros();
                bits &= bits - 1;
                let slot = (iy / 4) * 32 + (ix / 4) * 16 + (iy % 4) * 4 + ix % 4;
                let n = &mut counts[slot as usize];
                if *n == 32 {
                    return false;
                }
                bins[slot as usize][*n as usize] = index as u16;
                *n += 1;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(edges: &mut Vec<Edge>, layer: usize, x: f64, y: f64) {
        for (wall, winding) in [(x, -1), (x + 1., 1)] {
            edges.push(Edge {
                curve: Curve::line([wall, y], [wall, y + 1.]),
                layer,
                winding,
                start: (y * SCALE) as i64,
                end: ((y + 1.) * SCALE) as i64,
            });
        }
    }
    #[test]
    fn saturated_region_keeps_shared_edges_for_the_scan() {
        let mut f = Frame2d::default();
        let mut edges = Vec::new();
        // 第一层跨两个块。恰好填满的掩码仍可执行，再多一层则整块交回扫描。
        rect(&mut edges, 0, 17.25, 3.);
        for i in 1..=32 {
            rect(&mut edges, i, 18., 3.);
        }
        rect(&mut edges, 33, 6., 3.);
        let result = Rectangles::extract(&mut f, &mut edges, &[[0.2; 4]; 34], [32, 16]).unwrap();
        assert!(result.owns(0));
        assert!(!result.owns(1));
        assert_eq!(edges.len(), 66);
        assert!(edges.iter().all(|e| e.layer <= 32));
        assert_eq!(f.jump_stats.rect_layers, 1);
        assert_eq!(f.jump_stats.rect_refs, 2);
    }
    #[test]
    fn exact_mask_and_budget_fallback() {
        for n in [32, 33] {
            let mut f = Frame2d::default();
            let mut edges = Vec::new();
            for i in 0..n {
                rect(&mut edges, i, 7., 7.);
            }
            let result =
                Rectangles::extract(&mut f, &mut edges, &vec![[0.2; 4]; n], [16, 16]).unwrap();
            assert_eq!(result.owns(0), n == 32);
            assert_eq!(edges.is_empty(), n == 32);
        }
        let mut f = Frame2d::default();
        let mut edges = Vec::new();
        rect(&mut edges, 0, 1., 2.);
        let result = Rectangles::extract(&mut f, &mut edges, &[[0.2; 4]], [4096, 4096]).unwrap();
        assert!(!result.owns(0));
        assert_eq!(edges.len(), 2);
        assert!(f.instances.is_empty() && f.words.is_empty());
    }
}
