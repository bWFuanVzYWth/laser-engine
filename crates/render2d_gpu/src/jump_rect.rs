//! 按完整 Mitchell 支撑域分配矩形块。浅层限制候选数，深层限制子格切分次数。
//! 依据裁剪后的真实边判定，保留张成相邻扫描块所需的所有边。
use crate::{
    Error, Frame2d, Instance,
    jump_curve::{Curve, Edge, SCALE},
};

// 全块只做线性分桶。积分阶段单个子区仍至多访问 4096 层。
const MAX_REGION_REFS: usize = 4096;
const MAX_TILE_REFS: usize = 4 * MAX_REGION_REFS;
const SPLIT_REFS: usize = 256;
const CUT_BUDGET: usize = 32768;

// 简单填充在分流前只保留裁剪后的四条边界。高度仍用事件刻度。
pub(super) struct Fill {
    pub layer: usize,
    pub bounds: [f64; 4],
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
    offset: usize,
    refs: Vec<u32>,
}
#[derive(Default)]
pub(super) struct Rectangles {
    owned: Vec<bool>,
    // 设备区间目录在常规跳变子行目录之前，单位 uint2。
    pub(super) pairs: usize,
}
impl Rectangles {
    pub(super) fn owns(&self, id: usize) -> bool {
        self.owned.get(id).copied().unwrap_or(false)
    }
    pub(super) fn extract(
        f: &mut Frame2d,
        edges: &mut Vec<Edge>,
        colors: &[[f32; 4]],
        extent: [u32; 2],
        fills: &[Fill],
    ) -> Result<Self, Error> {
        // classify 只写候选与分流标志，失败时整帧失效。未命中必须恢复原始边序。
        let mut transfer = vec![false; fills.len()];
        let result = Self::classify(f, edges, colors, extent, fills, &mut transfer)?;
        // 等位事件以输入边号破平局，回退的矩形必须插回原层序。
        let missing = transfer.iter().filter(|&&m| !m).count();
        f.jump_stats.rect_layers = fills.len() - missing;
        if missing != 0 {
            let mut merged = Vec::with_capacity(edges.len() + 2 * missing);
            let mut previous = 0;
            for (fill, moved) in fills.iter().zip(transfer) {
                if moved {
                    continue;
                }
                let layer = fill.layer;
                let start = previous;
                while previous < edges.len() && edges[previous].layer < layer {
                    previous += 1;
                }
                merged.extend_from_slice(&edges[start..previous]);
                let [l, t, r, b] = fill.bounds;
                for (wall, winding) in [(l, -1), (r, 1)] {
                    merged.push(Edge {
                        curve: Curve::line([wall, t], [wall, b]),
                        layer,
                        winding,
                        start: (t * SCALE) as i64,
                        end: (b * SCALE) as i64,
                    });
                }
            }
            merged.extend_from_slice(&edges[previous..]);
            *edges = merged;
        }
        Ok(result)
    }
    fn classify(
        f: &mut Frame2d,
        edges: &[Edge],
        colors: &[[f32; 4]],
        extent: [u32; 2],
        fills: &[Fill],
        transfer: &mut [bool],
    ) -> Result<Self, Error> {
        let [cols, rows] = extent.map(|x| x.div_ceil(16) as usize);
        let Some(n) = cols.checked_mul(rows) else {
            return Ok(Self::default());
        };
        if n == 0
            || fills.len() > u32::MAX as usize
            || n > crate::MAX_BUFFER_BYTES / 2048
            || n > fills.len() * 8
        {
            return Ok(Self::default());
        }
        // 每个待展开填充对应两条竖壁。预算耗尽时还没有写出任何设备块。
        let mut budget = (edges.len() + 2 * fills.len()) * 4;
        let mut tiles: Vec<Tile> = (0..n).map(|_| Tile::default()).collect();
        let mut background = [0.; 4];
        // 先封锁曲线等其他图层可能影响的块。再按原顺序追加小矩形。
        let others = edges
            .chunk_by(|a, b| a.layer == b.layer)
            .map(|g| (None, bounds(g)));
        let rects = fills.iter().enumerate().map(|(i, r)| (Some(i), r.bounds));
        for (id, [l, t, r, b]) in others.chain(rects) {
            let allowed = id.is_some_and(|i| {
                colors[fills[i].layer]
                    .iter()
                    .all(|x| (0.0..=1.).contains(x))
            });
            if allowed
                && id.is_some_and(|i| fills[i].layer == 0)
                && l == 0.
                && t == 0.
                && r == extent[0] as f64
                && b == extent[1] as f64
            {
                background = colors[0];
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
                transfer.fill(false);
                return Ok(Self::default());
            };
            budget = next;
            let allowed = allowed && r - l <= 16. && b - t <= 16.;
            if let Some(i) = id {
                transfer[i] = allowed;
            }
            for y in top..bottom {
                for tile in &mut tiles[y * cols + left..y * cols + right] {
                    if !allowed || tile.refs.len() == MAX_TILE_REFS {
                        tile.blocked = true;
                    }
                    if tile.blocked {
                        if let Some(i) = id {
                            transfer[i] = false;
                        }
                    } else {
                        tile.refs.push(id.unwrap() as u32);
                    }
                }
            }
        }
        let mut heaviest = 0;
        let mut pairs = 0;
        // 精确前缀划分独占写入区间。并行阶段不碰跨块共享的图层转移标志。
        let mut reserve = 0;
        for tile in &mut tiles {
            tile.offset = reserve;
            if !tile.blocked && !tile.refs.is_empty() {
                reserve += 1 + 8 * tile.refs.len();
            }
        }
        let begin = f.words.len();
        let parallel = !cfg!(target_family = "wasm")
            && reserve >= 500000
            && crate::check_len::<u32>(begin + reserve).is_ok();
        if parallel {
            f.words.resize(begin + reserve, 0);
            std::thread::scope(|scope| {
                let mut rest = tiles.as_mut_slice();
                let mut words = &mut f.words[begin..];
                let mut first = 0;
                let mut offset = 0;
                for k in 1..=6 {
                    let n = rest.partition_point(|t| {
                        t.offset < (reserve / 6) * k + ((reserve % 6) * k) / 6
                    });
                    let (chunk, tail) = rest.split_at_mut(n);
                    let next = tail.first().map_or(reserve, |t| t.offset);
                    let (dest, after) = words.split_at_mut(next - offset);
                    let mut job = move || {
                        for (j, tile) in chunk.iter_mut().enumerate() {
                            if tile.blocked || tile.refs.is_empty() {
                                continue;
                            }
                            let at = tile.offset - offset;
                            let i = first + j;
                            tile.blocked = !pack(
                                &mut dest[at..at + 1 + 8 * tile.refs.len()],
                                &tile.refs,
                                fills,
                                colors,
                                ((i % cols) * 16) as f64,
                                ((i / cols) * 16) as f64,
                                extent,
                            );
                        }
                    };
                    if k == 6 {
                        job();
                    } else {
                        std::thread::Builder::new()
                            .spawn_scoped(scope, job)
                            .map_err(|_| Error::Capacity)?;
                    }
                    first += n;
                    offset = next;
                    rest = tail;
                    words = after;
                }
                Ok::<(), Error>(())
            })?;
        } else if crate::check_len::<u32>(begin + reserve).is_ok() {
            f.words.reserve(reserve);
        }
        let mut cursor = begin;
        let mut owned = vec![false; n];
        for (i, tile) in tiles.into_iter().enumerate() {
            if tile.refs.is_empty() {
                continue;
            }
            let x = ((i % cols) * 16) as f64;
            let y = ((i / cols) * 16) as f64;
            let dense = tile.refs.len() > 32;

            let table = cursor;
            let size = 1 + 8 * tile.refs.len();
            if !parallel && !tile.blocked {
                crate::check_len::<u32>(table + size)?;
                f.words.resize(table + size, 0);
            }
            if tile.blocked
                || (!parallel
                    && !pack(
                        &mut f.words[table..],
                        &tile.refs,
                        fills,
                        colors,
                        x,
                        y,
                        extent,
                    ))
            {
                for j in tile.refs {
                    transfer[j as usize] = false;
                }
                continue;
            }
            if parallel && table != begin + tile.offset {
                let from = begin + tile.offset;
                f.words.copy_within(from..from + size, table);
            }
            cursor += size;
            owned[i] = true;
            let split = tile.refs.len() >= SPLIT_REFS;
            let slot = if dense {
                let start = pairs + 1;
                pairs += 64 * (1 + tile.refs.len().div_ceil(32));
                if split {
                    pairs += 76 * 76;
                }
                crate::check_len::<[u32; 2]>(pairs)?;
                start as u32
            } else {
                0
            };
            crate::check_len::<Instance>(f.instances.len() + 1)?;
            f.instances.push(Instance {
                rect: [x as f32, y as f32, 16., f32::from_bits(slot)],
                color: background,
                params: [5., f32::from_bits(table as u32), 0., 0.],
            });
            f.tiles.data.extend([x as u32, y as u32, 0, 0]);
            // 只交换互斥的输出块和对应块头。热点块优先，块内仍按原画序。
            if split {
                let dst = f.jump_stats.split_tiles;
                let last = f.instances.len() - 1;
                f.instances.swap(dst, last);
                f.tiles.data.as_chunks_mut::<4>().0.swap(dst, last);
                if tile.refs.len() >= 2 * SPLIT_REFS {
                    f.instances.swap(heaviest, dst);
                    f.tiles.data.as_chunks_mut::<4>().0.swap(heaviest, dst);
                    heaviest += 1;
                }
                f.jump_stats.split_tiles += 1;
            }
            f.jump_stats.rect_refs += tile.refs.len();
        }
        f.words.truncate(cursor);
        f.jump_stats.rect_tiles = f.instances.len();

        Ok(Self { owned, pairs })
    }
}

fn pack(
    dst: &mut [u32],
    refs: &[u32],
    fills: &[Fill],
    colors: &[[f32; 4]],
    x: f64,
    y: f64,
    extent: [u32; 2],
) -> bool {
    dst[0] = refs.len() as u32;
    for (record, &id) in dst[1..].as_chunks_mut::<8>().0.iter_mut().zip(refs) {
        let fill = &fills[id as usize];
        let [l, t, r, b] = fill.bounds;
        record[..4].copy_from_slice(&[l - x, t - y, r - x, b - y].map(|v| (v as f32).to_bits()));
        record[4..].copy_from_slice(&colors[fill.layer].map(f32::to_bits));
    }
    let packed = &dst[1..];
    if refs.len() <= 32 || regular_cuts(packed) {
        return true;
    }
    let limit = cut_limit(packed);
    refs.len() <= limit || bounded_regions(packed, x as f32, y as f32, extent, limit)
}

// 用与 binRectangles 相同的局部 FP32 范围计数，包含视口钳位和重叠支撑。
// 全块的切点上界也适用于子集。仅在全块判据失败时细查实际访问的层数。
fn bounded_regions(packed: &[u32], x: f32, y: f32, extent: [u32; 2], limit: usize) -> bool {
    let mut counts = [0u16; 64];
    let ranges = |base: f32, n: u32| {
        [-1.5, 1.25, 4., 6.75, 6.5, 9.25, 12., 14.75].map(|off| {
            let p = base + off;
            let clamp = |v: f32| v.clamp(0., n as f32 - 0.25) - base;
            (clamp(p), clamp(p + 2.5) + 0.25)
        })
    };
    let xs = ranges(x, extent[0]);
    let ys = ranges(y, extent[1]);
    for rect in packed.as_chunks::<8>().0 {
        let [l, t, r, b] = std::array::from_fn(|k| f32::from_bits(rect[k]));
        let hits = |lo: f32, hi: f32, ranges: &[(f32, f32); 8]| {
            let mut mask = 0u32;
            for (k, &(a, b)) in ranges.iter().enumerate() {
                if lo < b && hi > a {
                    mask |= 1 << k;
                }
            }
            mask
        };
        let mx = hits(l, r, &xs);
        let mut my = hits(t, b, &ys);
        while my != 0 {
            let iy = my.trailing_zeros();
            my &= my - 1;
            let mut bits = mx;
            while bits != 0 {
                let ix = bits.trailing_zeros();
                bits &= bits - 1;
                let slot = (iy / 4) * 32 + (ix / 4) * 16 + (iy % 4) * 4 + ix % 4;
                let n = &mut counts[slot as usize];
                if *n as usize == limit {
                    return false;
                }
                *n += 1;
            }
        }
    }
    true
}

// 每条边按最近的四分之一像素格壁分类。每个轴的一个开子格只可能
// 接触两道格壁、每壁两种边。同类值唯一时最多四个切点，冲突交回精确计数。
// 局部坐标乘四位于 [-70,134]，加偏置后 FP32 的间距为 1，低八位即槽号。
// 零是格壁，忽略它不会漏掉内部切点。
fn regular_cuts(packed: &[u32]) -> bool {
    if packed.len() / 8 > CUT_BUDGET / 25 {
        return false;
    }
    let mut slots = [[0u32; 256]; 4];
    for rect in packed.as_chunks::<8>().0 {
        let mut conflict = false;
        for k in 0..4 {
            let key = rect[k];
            let id = (f32::from_bits(key) * 4. + (8_388_608. + 128.)).to_bits() as u8;
            let old = &mut slots[k][id as usize];
            conflict |= (*old != 0) & (*old != key);
            *old = key;
        }
        if conflict {
            return false;
        }
    }
    true
}

// 对深叠加只接受每轴每个子格内切点种类有界的块。按传给设备的局部 FP32 去重。
#[cfg(test)]
fn simple_cuts(packed: &[u32]) -> bool {
    packed.len() / 8 <= cut_limit(packed)
}

fn cut_limit(packed: &[u32]) -> usize {
    let mut cuts = [[0u32; 8]; 152];
    let mut counts = [0u8; 152];
    let mut parts = [1usize; 2];
    for rect in packed.as_chunks::<8>().0 {
        for i in 0..4 {
            let axis = i % 2;
            let key = rect[i];
            let q = f32::from_bits(key) * 4.;
            // 乘四是精确的二进制缩放。格壁端点不切开子格，零可作空槽。
            if q <= -6. || q >= 70. || q == q.trunc() {
                continue;
            }
            let index = axis * 76 + (q.floor() as i32 + 6) as usize;
            let v = &mut cuts[index];
            if v[0] == key || v[1] == key {
                continue;
            }
            let n = counts[index] as usize;
            if n > 2 && v[2..n].contains(&key) {
                continue;
            }
            if n == 8 {
                return 32;
            }
            v[n] = key;
            counts[index] += 1;
            parts[axis] = parts[axis].max(n + 2);
        }
    }
    (CUT_BUDGET / (parts[0] * parts[1])).min(MAX_REGION_REFS)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(layer: usize, x: f64, y: f64) -> Fill {
        Fill {
            layer,
            bounds: [x, y, x + 1., y + 1.],
        }
    }
    #[test]
    fn parallel_rejection_compacts_following_tables() {
        let mut f = Frame2d::default();
        let mut edges = Vec::new();
        let fills: Vec<_> = (0..65536)
            .map(|i| {
                let tile = i / 256;
                let dx = if tile == 83 {
                    (i % 256) as f64 / 512.
                } else {
                    0.
                };
                rect(
                    i,
                    (tile % 16 * 16 + 6) as f64 + dx,
                    (tile / 16 * 16 + 6) as f64,
                )
            })
            .collect();
        let result = Rectangles::extract(
            &mut f,
            &mut edges,
            &vec![[0.2; 4]; fills.len()],
            [256, 256],
            &fills,
        )
        .unwrap();
        assert!(!result.owns(83));
        assert_eq!(edges.len(), 512);
        let size = 1 + 8 * 256;
        assert_eq!(f.words.len(), 255 * size);
        assert_eq!(f.instances.len(), 255);
        for (i, it) in f.instances.iter().enumerate() {
            assert_eq!(it.params[1].to_bits() as usize, i * size);
            assert_eq!(f.words[i * size], 256);
        }
    }
    #[test]
    fn saturated_region_keeps_shared_edges_for_the_scan() {
        let mut f = Frame2d::default();
        let mut edges = Vec::new();
        let mut fills = vec![rect(0, 17.25, 3.)];
        // 第一层跨两个块。第二块既超过一字掩码，也有过多不同切点。
        for i in 1..=32 {
            fills.push(rect(i, 18. + i as f64 / 256., 3.));
        }
        fills.push(rect(33, 6., 3.));
        let result =
            Rectangles::extract(&mut f, &mut edges, &[[0.2; 4]; 34], [32, 16], &fills).unwrap();
        assert!(result.owns(0));
        assert!(!result.owns(1));
        assert_eq!(edges.len(), 66);
        assert!(edges.iter().all(|e| e.layer <= 32));
        assert_eq!(f.jump_stats.rect_layers, 1);
        assert_eq!(f.jump_stats.rect_refs, 2);
        assert_eq!(f.words.len(), 17);
    }
    #[test]
    fn exact_mask_and_budget_fallback() {
        for n in [32, 33, 255, 256, 257, 4096, 4097] {
            let mut f = Frame2d::default();
            let mut edges = Vec::new();
            let fills: Vec<_> = (0..n).map(|i| rect(i, 7., 7.)).collect();
            let result =
                Rectangles::extract(&mut f, &mut edges, &vec![[0.2; 4]; n], [16, 16], &fills)
                    .unwrap();
            assert_eq!(result.owns(0), n <= 4096);
            assert_eq!(
                f.jump_stats.split_tiles,
                usize::from((256..=4096).contains(&n))
            );
            assert_eq!(edges.is_empty(), n <= 4096);
            assert_eq!(result.pairs > 0, (33..=4096).contains(&n));
        }
        let mut f = Frame2d::default();
        let mut edges = Vec::new();
        let result = Rectangles::extract(
            &mut f,
            &mut edges,
            &[[0.2; 4]],
            [4096, 4096],
            &[rect(0, 1., 2.)],
        )
        .unwrap();
        assert!(!result.owns(0));
        assert_eq!(edges.len(), 2);
        assert!(f.instances.is_empty() && f.words.is_empty());
    }
    #[test]
    fn budgets_follow_regions_even_when_layers_interleave() {
        // 每个子区最多 4096 层，四个角在画序上交错。
        let mut f = Frame2d::default();
        let mut edges = Vec::new();
        let fills: Vec<_> = (0..MAX_TILE_REFS)
            .map(|i| {
                rect(
                    i,
                    if i & 1 == 0 { 3. } else { 12. },
                    if i & 2 == 0 { 3. } else { 12. },
                )
            })
            .collect();
        let out = Rectangles::extract(
            &mut f,
            &mut edges,
            &vec![[0.2; 4]; fills.len()],
            [16, 16],
            &fills,
        )
        .unwrap();
        assert!(out.owns(0));
        assert!(edges.is_empty());
        assert_eq!(f.words[0] as usize, fills.len());
        // 两个相邻区域的支撑相交，各自独立时能通过的集合在公共区域内超限。
        let mut packed = vec![[0u32; 8]; 4097];
        for (i, r) in packed.iter_mut().enumerate() {
            let x = if i % 2 == 0 { 6.5f32 } else { 6.625 };
            r[..4].copy_from_slice(&[x, 6.5, x + 0.125, 6.75].map(f32::to_bits));
        }
        assert!(!bounded_regions(
            bytemuck::cast_slice(&packed),
            0.,
            0.,
            [16, 16],
            4096
        ));
        assert!(bounded_regions(
            bytemuck::cast_slice(&packed[..4096]),
            0.,
            0.,
            [16, 16],
            4096
        ));
    }
    #[test]
    fn regular_certificate_implies_exact_cut_budget() {
        for i in -6..70 {
            let x = i as f32 * 0.25;
            let mut records = vec![[0u32; 8]; CUT_BUDGET / 25];
            for (j, r) in records.iter_mut().enumerate() {
                let l = if j % 2 == 0 { x.next_up() } else { x + 0.1875 };
                let h = if j % 2 == 0 {
                    x + 0.0625
                } else {
                    (x + 0.25).next_down()
                };
                r[..4].copy_from_slice(&[l, l, h, h].map(f32::to_bits));
            }
            assert!(regular_cuts(bytemuck::cast_slice(&records)));
            assert!(simple_cuts(bytemuck::cast_slice(&records)));
            records.push(records[0]);
            assert!(!regular_cuts(bytemuck::cast_slice(&records)));
        }
        let mut records = vec![[0u32; 8]; 64];
        records[0][0] = 0.02f32.to_bits();
        records[1][0] = 0.03f32.to_bits();
        assert!(!regular_cuts(bytemuck::cast_slice(&records)));
    }
    #[test]
    fn deep_cut_budget_counts_distinct_interior_coordinates() {
        for (n, allowed) in [(2048, true), (2049, false)] {
            let mut records = vec![[0u32; 8]; n];
            for (k, r) in records.iter_mut().enumerate() {
                let v = ((1 + k % 3) as f32 / 16.).to_bits();
                r[..4].copy_from_slice(&[v, v, 1f32.to_bits(), 1f32.to_bits()]);
            }
            assert_eq!(simple_cuts(bytemuck::cast_slice(&records)), allowed);
        }
    }
    #[test]
    fn rejected_fills_recover_layer_order() {
        let mut f = Frame2d::default();
        let mut edges = vec![Edge {
            layer: 1,
            curve: Curve::line([1., 0.], [2., 3.]),
            start: 0,
            end: 3 * SCALE as i64,
            winding: 1,
        }];
        let fills = [rect(0, 2., 2.), rect(2, 3., 3.)];
        let result =
            Rectangles::extract(&mut f, &mut edges, &[[0.2; 4]; 3], [16, 16], &fills).unwrap();
        assert!(!result.owns(0));
        assert_eq!(
            edges.iter().map(|e| e.layer).collect::<Vec<_>>(),
            [0, 0, 1, 2, 2]
        );
    }
}
