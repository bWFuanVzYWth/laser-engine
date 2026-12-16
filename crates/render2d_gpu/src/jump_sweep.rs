//! 活动边左至右的前缀状态。只复制改变图层的归约路径，旧根仍可供未受影响的边使用。
use crate::{
    Error,
    jump_curve::{Curve, Edge},
    jump_order::Order,
};
use std::collections::{BTreeMap, BTreeSet};
pub(super) type Rgba = [f64; 4];
#[derive(Clone, Copy, Default)]
struct Node {
    children: [u32; 2],
    winding: i32,
    color: Rgba,
}
struct States<'a> {
    arena: Vec<Node>,
    colors: &'a [Rgba],
}
impl States<'_> {
    fn update(&mut self, root: u32, lo: usize, hi: usize, e: Edge) -> Result<u32, Error> {
        let mut n = self.arena[root as usize];
        if hi - lo == 1 {
            n.winding += e.winding;
            n.color = if n.winding != 0 {
                self.colors[lo]
            } else {
                [0.; 4]
            };
        } else {
            let mid = (lo + hi) / 2;
            if e.layer < mid {
                n.children[0] = self.update(n.children[0], lo, mid, e)?
            } else {
                n.children[1] = self.update(n.children[1], mid, hi, e)?
            }
            let [back, front] = n.children.map(|i| self.arena[i as usize].color);
            n.color = std::array::from_fn(|i| front[i] + (1. - front[3]) * back[i]);
        }
        if n.winding == 0 && n.children == [0; 2] {
            return Ok(0);
        }
        if self.arena.len() >= 4_194_304 {
            return Err(Error::Capacity);
        }
        self.arena.push(n);
        Ok((self.arena.len() - 1) as u32)
    }
}
#[derive(Default, Clone, Copy)]
struct Prefix {
    root: u32,
    from: i64,
    jump: Rgba,
}
#[derive(Clone, Copy)]
pub(super) struct Span {
    pub curve: Curve,
    pub lo: i64,
    pub hi: i64,
    pub jump: Rgba,
}
/// 每次完整准备的实际工作量。只统计单调边之后的事件路径。
#[derive(Default, Clone, Copy, Debug)]
pub struct JumpStats {
    /// 已证明可独立积分的块引用总量。非零时没有构造扫描线。
    pub direct_refs: usize,
    /// 直接路径中所有实例都是独立的小路径，可以在 Mitchell 下复用轴和字形。
    pub paths: bool,
    /// 裁剪后的单调边数。
    pub edges: usize,
    /// 相邻边次序证书的求解次数。
    pub certificates: usize,
    /// 相邻逆序交换次数，含同一高度的复合事件。
    pub swaps: usize,
    /// 重新计算的前缀数量，含横边穿越。
    pub updates: usize,
    /// 非零颜色差的片段数。
    pub spans: usize,
    /// 在同格内合并直线矩之后的片段数。
    pub reduced: usize,
    /// 发送到 GPU 的块内片段引用数。
    pub references: usize,
    /// 持久归约树节点总数。
    pub nodes: usize,
}
pub(super) fn sweep(
    edges: &[Edge],
    colors: &[Rgba],
    stats: &mut JumpStats,
) -> Result<Vec<Span>, Error> {
    stats.edges = edges.len();
    // 即使浮点误判制造了伪事件，交换数和前缀更新都不能突破二次界。
    let square = edges.len().saturating_mul(edges.len());
    let swap_limit = square.saturating_mul(20).min(1 << 22);
    let update_limit = square.saturating_mul(4).min(1 << 23);
    let mut states = States {
        arena: vec![Node::default()],
        colors,
    };
    let mut prefix = vec![Prefix::default(); edges.len()];
    let mut active = Order::default();
    let mut spans = Vec::new();
    let mut events = BTreeSet::new();
    let mut next = vec![None; edges.len()];
    const START: usize = usize::MAX;
    const END: usize = START - 1;
    for (i, e) in edges.iter().enumerate() {
        events.insert((e.start, i, START));
        events.insert((e.end, i, END));
    }
    // 一个高度内多次查秩和排序时复用曲线横坐标。每条边只保留最后一次求值。
    let mut cache = vec![(-1i64, 0.); edges.len()];
    let mut x_at = |i: usize, t: i64| {
        if cache[i].0 != t {
            cache[i] = (t, edges[i].curve.x(crate::jump_curve::y_at(t)))
        }
        cache[i].1
    };
    let mut before = |a: usize, b: usize, t| {
        let x = x_at(a, t);
        let y = x_at(b, t);
        x < y || (x == y && a < b)
    };
    let close = |i: usize, p: Prefix, t: i64, spans: &mut Vec<Span>| -> Result<(), Error> {
        if p.from < t && p.jump != [0.; 4] {
            if spans.len() >= 1 << 20 {
                return Err(Error::Capacity);
            }
            spans.push(Span {
                curve: edges[i].curve,
                lo: p.from,
                hi: t,
                jump: p.jump,
            });
        }
        Ok(())
    };
    let renew_at = |active: &Order,
                    r: usize,
                    t: i64,
                    next: &mut [Option<(i64, usize, usize)>],
                    events: &mut BTreeSet<(i64, usize, usize)>,
                    stats: &mut JumpStats|
     -> Result<(), Error> {
        let Some(i) = active.get(r) else {
            return Ok(());
        };
        if let Some(event) = next[i].take() {
            events.remove(&event);
        }
        if let Some(j) = active.get(r + 1) {
            stats.certificates += 1;
            if let Some(y) = edges[i].next(edges[j], t, i < j)? {
                let event = (y, i, j);
                next[i] = Some(event);
                events.insert(event);
            }
        }
        Ok(())
    };
    let save = |spans: &mut Vec<Span>,
                p: &mut Prefix,
                i: usize,
                t: i64,
                root: u32,
                new: u32,
                states: &States<'_>,
                stats: &mut JumpStats|
     -> Result<(), Error> {
        let jump = std::array::from_fn(|k| {
            states.arena[root as usize].color[k] - states.arena[new as usize].color[k]
        });

        if jump != p.jump {
            close(i, *p, t, spans)?;
            p.from = t;
            p.jump = jump;
        }
        p.root = new;
        stats.updates += 1;
        if stats.updates > update_limit {
            return Err(Error::Capacity);
        }
        Ok(())
    };
    let mut start = Vec::new();
    let mut end = Vec::new();
    let mut cross = Vec::new();
    let mut removed = Vec::new();
    let mut ranks = Vec::new();
    while let Some(&(t, _, _)) = events.first() {
        start.clear();
        end.clear();
        cross.clear();
        removed.clear();
        ranks.clear();
        while events.first().is_some_and(|e| e.0 == t) {
            let (_, id, j) = events.pop_first().unwrap();
            match j {
                START => start.push(id),
                END => end.push(id),
                _ => {
                    next[id] = None;
                    cross.push(id)
                }
            }
        }
        // 孤立交换只改变中间一个前缀。交换后第二条边的根与交换前完全相同，
        // 先验证两侧邻接，复合交点仍由下方的通用逻辑处理。
        if start.is_empty() && end.is_empty() && cross.len() == 1 {
            let i = cross[0];
            let r = active.rank(|j| before(j, i, t - 1));
            let prev = r.checked_sub(1).and_then(|k| active.get(k));
            if active.get(r) == Some(i)
                && let Some(j) = active.get(r + 1)
                && before(j, i, t)
                && prev.is_none_or(|a| before(a, j, t))
                && active.get(r + 2).is_none_or(|b| before(i, b, t))
            {
                stats.swaps += 1;
                if stats.swaps > swap_limit {
                    return Err(Error::Capacity);
                }
                let root = prev.map_or(0, |a| prefix[a].root);
                let last = prefix[j].root;
                let middle = states.update(root, 0, colors.len(), edges[j])?;
                save(
                    &mut spans,
                    &mut prefix[j],
                    j,
                    t,
                    root,
                    middle,
                    &states,
                    stats,
                )?;
                save(
                    &mut spans,
                    &mut prefix[i],
                    i,
                    t,
                    middle,
                    last,
                    &states,
                    stats,
                )?;
                active.replace(r, j);
                active.replace(r + 1, i);
                for rank in r.saturating_sub(1)..=r + 1 {
                    renew_at(&active, rank, t, &mut next, &mut events, stats)?;
                }
                continue;
            }
        }
        // 删除时仍按上一高度的顺序查找。移除的绕数差记在其右侧的间隙。
        for &i in &end {
            let r = active.rank(|j| before(j, i, t - 1));
            if active.get(r) != Some(i) {
                return Err(Error::JumpPredicate);
            }
            removed.push((r, i));
        }
        removed.sort_unstable();
        let mut changes = BTreeMap::<usize, Vec<(usize, i32)>>::new();
        let mut check = BTreeSet::new();
        for (k, (r, i)) in removed.iter().copied().enumerate() {
            if let Some(event) = next[i].take() {
                events.remove(&event);
            }
            close(i, prefix[i], t, &mut spans)?;
            active.remove(r - k);
            changes
                .entry(r - k)
                .or_default()
                .push((edges[i].layer, -edges[i].winding));
            if r > k {
                check.insert(r - k - 1);
            }
        }
        for &i in &cross {
            let r = active.rank(|j| before(j, i, t - 1));
            if active.get(r) != Some(i) {
                return Err(Error::JumpPredicate);
            }
            check.insert(r);
            changes.entry(r).or_default();
        }
        // 一次交换只可能破坏两侧的邻接。相同高度内每次成功交换减少一个逆序对。
        while let Some(r) = check.pop_first() {
            let (Some(i), Some(j)) = (active.get(r), active.get(r + 1)) else {
                continue;
            };
            if !before(j, i, t) {
                continue;
            }
            stats.swaps += 1;
            if stats.swaps > swap_limit {
                return Err(Error::Capacity);
            }
            active.replace(r, j);
            active.replace(r + 1, i);
            changes.entry(r).or_default();
            changes.entry(r + 1).or_default();
            if r > 0 {
                check.insert(r - 1);
            }
            check.insert(r + 1);
        }
        // 同高的新边一次排序。先记录插入前的秩，避免逐项平移所有待修复位置。
        start.sort_unstable_by(|&a, &b| {
            if a == b {
                std::cmp::Ordering::Equal
            } else if before(a, b, t) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        ranks.extend(start.iter().map(|&id| active.rank(|j| before(j, id, t))));
        let mut dirty = BTreeMap::<usize, Vec<(usize, i32)>>::new();
        for (r, delta) in changes {
            let pos = r + ranks.partition_point(|&x| x <= r);
            dirty.entry(pos).or_default().extend(delta);
        }
        for (k, i) in start.iter().copied().enumerate() {
            let r = ranks[k] + k;
            active.insert(r, i);
            dirty
                .entry(r)
                .or_default()
                .push((edges[i].layer, edges[i].winding));
        }
        // 只重建改变的相邻对证书，队列中每条活动边最多一个未来事件。
        let mut renew = BTreeSet::new();
        for &r in dirty.keys() {
            renew.insert(r);
            if r > 0 {
                renew.insert(r - 1);
            }
        }
        for r in renew {
            renew_at(&active, r, t, &mut next, &mut events, stats)?;
        }
        // 前缀净变化归零即可跳到下一处编辑，水平边只访问真正跨越的活动边。
        let mut delta = BTreeMap::<usize, i32>::new();
        let mut r = 0;
        while !dirty.is_empty() || !delta.is_empty() {
            if delta.is_empty() {
                r = *dirty.first_key_value().unwrap().0;
            }
            if let Some(ds) = dirty.remove(&r) {
                for (layer, d) in ds {
                    let v = delta.entry(layer).or_default();
                    *v += d;
                    if *v == 0 {
                        delta.remove(&layer);
                    }
                }
            }
            if let Some(i) = active.get(r) {
                let root = if r == 0 {
                    0
                } else {
                    prefix[active.get(r - 1).unwrap()].root
                };
                let new = states.update(root, 0, colors.len(), edges[i])?;
                save(&mut spans, &mut prefix[i], i, t, root, new, &states, stats)?;
            } else if !delta.is_empty() {
                return Err(Error::JumpPredicate);
            }
            r += 1;
        }
    }
    stats.nodes = states.arena.len();
    stats.spans = spans.len();
    Ok(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jump_curve::{tick, y_at};
    fn line(a: f64, b: f64, l: usize, w: i32) -> Edge {
        Edge {
            curve: Curve::line([a, 0.], [b, 10.]),
            layer: l,
            winding: w,
            start: 0,
            end: tick(10.),
        }
    }
    #[test]
    fn sparse_survives_capacity_boundaries() {
        for n in [16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 1024] {
            let mut edges = Vec::new();
            for i in 0..n {
                let x = (i * 257 % n) as f64 / 8192.;
                edges.push(line(x, x + 1., i, -1));
                edges.push(line(x + 2., x + 3., i, 1));
            }
            let mut stats = JumpStats::default();
            sweep(&edges, &vec![[0.01; 4]; n], &mut stats).unwrap();
            assert_eq!(stats.swaps, 0);
            assert_eq!(stats.updates, 2 * n);
            assert_eq!(stats.certificates, 2 * n - 1);
            assert!(
                stats.nodes <= 1 + stats.updates * (1 + n.next_power_of_two().ilog2() as usize)
            );
        }
    }
    #[test]
    fn simultaneous_reversal_counts_pair_multiplicity() {
        for n in [8, 32, 65, 129] {
            let mut edges = Vec::new();
            for i in 0..n {
                edges.push(line(i as f64, (n - i) as f64, i, -1));
                edges.push(line((i + n + 1) as f64, (i + n + 1) as f64, i, 1));
            }
            let mut s = JumpStats::default();
            sweep(&edges, &vec![[0.01; 4]; n], &mut s).unwrap();
            assert_eq!(s.swaps, n * (n - 1) / 2);
            assert!(s.updates <= 4 * n);
        }
    }
    #[test]
    fn horizontal_changes_and_oblique_crossings_preserve_painter_order() {
        let mut seed = 47u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 16) % 10) as f64
        };
        for _ in 0..20 {
            let mut colors = Vec::new();
            let mut edges = Vec::new();
            for i in 0..24 {
                let y = sample() * 0.5;
                let z = 5.5 + sample() * 0.5;
                let a = sample();
                let b = sample();
                for (w, d) in [(-1, 0.), (1, 2.)] {
                    edges.push(Edge {
                        curve: Curve::line([a + d, y], [b + d, z]),
                        layer: i,
                        winding: w,
                        start: tick(y),
                        end: tick(z),
                    });
                }
                colors.push([sample() / 40., 0., 0., 0.25]);
            }
            let spans = sweep(&edges, &colors, &mut JumpStats::default()).unwrap();
            for j in 0..73 {
                let t = tick(0.03125 + j as f64 * 0.1367);
                let y = y_at(t);
                for k in 0..24 {
                    let x = k as f64 * 0.5 + 0.123456;
                    let mut rgb = 0.;
                    for (pair, c) in edges.as_chunks::<2>().0.iter().zip(&colors) {
                        if pair[0].start <= t
                            && t < pair[0].end
                            && pair[0].curve.x(y) <= x
                            && pair[1].curve.x(y) > x
                        {
                            rgb = c[0] + (1. - c[3]) * rgb;
                        }
                    }
                    let got: f64 = spans
                        .iter()
                        .filter(|p| p.lo <= t && t < p.hi && p.curve.x(y) > x)
                        .map(|p| p.jump[0])
                        .sum();
                    assert!((rgb - got).abs() < 1e-12, "({x},{y}) {got} != {rgb}");
                }
            }
        }
    }
}
