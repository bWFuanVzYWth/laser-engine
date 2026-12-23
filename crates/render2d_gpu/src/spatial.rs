//! 归一化空间的两级 8×8 分类。只保存一级边界格的子表。
use super::glyph::Piece;

#[derive(Default, Clone, Copy)]
struct Mask {
    boundary: u64,
    solid: u64,
}

#[derive(Default)]
pub(super) struct Index {
    count: usize,
    pub(super) bytes: usize,
}

impl Mask {
    fn append(self, words: &mut Vec<u32>) {
        for value in [self.boundary, self.solid] {
            words.extend([value as u32, (value >> 32) as u32]);
        }
    }
}

// 控制多边形的包围盒同时包含曲线和弦。盒外用弦代替曲线不改变绕数。
// 细分只收紧包围盒，达到深度上限仍把整个盒标记为边界。
fn mark(c: Piece, depth: u32, boundary: &mut [u64; 64], cross: &mut [[i32; 64]; 64]) {
    let mut stack = [(c, depth); 7];
    let mut count = 1;
    while count > 0 {
        count -= 1;
        let (c, depth) = stack[count];
        let mut lo = c.points[0];
        let mut hi = lo;
        for p in &c.points[1..=c.degree] {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if depth < 6 && hi[0] - lo[0] > 0.75 && hi[1] - lo[1] > 0.75 {
            let (a, b) = c.split(0.5);
            stack[count] = (b, depth + 1);
            stack[count + 1] = (a, depth + 1);
            count += 2;
            continue;
        }
        // 留出 FP32 局部平移、乘加与坐标换算的舍入余量。
        let l = lo.map(|v| ((v - 0.001) as usize).min(63));
        let h = hi.map(|v| ((v + 0.001) as usize).min(63));
        let span = (!0u64 << l[0]) & (!0u64 >> (63 - h[0]));
        let a = c.points[0];
        let b = c.points[c.degree];
        for y in l[1]..=h[1] {
            boundary[y] |= span;
            let mid = y as f64 + 0.5;
            if (a[1] <= mid) != (b[1] <= mid) {
                let x = a[0] + (mid - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                cross[y][(x as usize).min(63)] += if b[1] > a[1] { 1 } else { -1 };
            }
        }
    }
}

impl Index {
    pub(super) fn stats(&self) -> (usize, usize) {
        (self.count, self.bytes)
    }
    pub(super) fn add(&mut self, words: &mut Vec<u32>, table: u32, pieces: &[Piece]) {
        if pieces.len() > 4096
            || words.len() + 260 > super::MAX_WORDS
            || words.try_reserve(260).is_err()
        {
            return;
        }
        let mut boundary = [0u64; 64];
        let mut cross = [[0i32; 64]; 64];
        for &c in pieces {
            mark(c, 0, &mut boundary, &mut cross);
        }
        let mut leaves = [Mask::default(); 64];
        for y in 0..64 {
            let mut winding = 0;
            for x in 0..64 {
                winding += cross[y][x];
                let leaf = &mut leaves[y / 8 * 8 + x / 8];
                let bit = 1u64 << ((y % 8) * 8 + x % 8);
                if boundary[y] >> x & 1 != 0 {
                    leaf.boundary |= bit;
                } else if winding != 0 {
                    leaf.solid |= bit;
                }
            }
            if winding != 0 {
                return;
            }
        }
        let mut root = Mask::default();
        for (i, leaf) in leaves.iter().enumerate() {
            if leaf.solid == u64::MAX {
                root.solid |= 1 << i;
            } else if leaf.boundary != 0 || leaf.solid != 0 {
                root.boundary |= 1 << i;
            }
        }
        let start = words.len();
        words[table as usize - 1] = start as u32;
        root.append(words);
        for (i, leaf) in leaves.into_iter().enumerate() {
            if root.boundary >> i & 1 != 0 {
                leaf.append(words);
            }
        }
        self.bytes += (words.len() - start) * 4;
        self.count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use render2d::OutlineSegment::Line;

    #[test]
    fn interior_hole_and_horizontal_edges() {
        let mut pieces = Vec::new();
        for ring in [
            [[0., 0.], [64., 0.], [64., 64.], [0., 64.]],
            [[21., 21.], [21., 43.], [43., 43.], [43., 21.]],
        ] {
            for i in 0..4 {
                pieces.push(Piece::new(Line([ring[i], ring[(i + 1) % 4]])));
            }
        }
        let mut words = vec![0; 16];
        let mut index = Index::default();
        index.add(&mut words, 1, &pieces);
        assert_eq!(words[0], 16);
        let load = |addr: usize| u64::from(words[addr]) | (u64::from(words[addr + 1]) << 32);
        let root = load(16);
        let solid = load(18);
        assert!(root.count_ones() < 64);
        for y in 0..64 {
            for x in 0..64 {
                let bit = 1u64 << (y / 8 * 8 + x / 8);
                let (edge, inside) = if root & bit == 0 {
                    (false, solid & bit != 0)
                } else {
                    let addr = 20 + 4 * (root & (bit - 1)).count_ones() as usize;
                    let mask = 1u64 << (y % 8 * 8 + x % 8);
                    (load(addr) & mask != 0, load(addr + 2) & mask != 0)
                };
                let in_hole = (21..43).contains(&x) && (21..43).contains(&y);
                if !edge {
                    assert_eq!(inside, !in_hole);
                }
                if x == 0 || y == 63 || (y == 20 && x == 30) {
                    assert!(edge);
                }
            }
        }
    }
}
