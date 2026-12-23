//! 活动边左至右的前缀状态。只复制改变图层的归约路径，旧根仍可供未受影响的边使用。
use crate::{
    Error,
    jump_curve::{Curve, Edge},
    jump_order::Order,
};
use std::collections::BTreeSet;
pub(super) type Rgba = [f64; 4];
// 将原归约树的左右选择编码成高位优先的路径。去掉单子树节点时保留
// 所有非空分叉的求值顺序，包括图层数不是二的幂的情形。
fn paths(keys: &mut [u32], key: u32, bit: u32) {
    let mut todo = vec![(keys, key, bit)];
    while let Some((keys, key, bit)) = todo.pop() {
        match keys.len() {
            0 => (),
            1 => keys[0] = key,
            n => {
                let (l, r) = keys.split_at_mut(n / 2);
                todo.push((r, key | bit, bit >> 1));
                todo.push((l, key, bit >> 1));
            }
        }
    }
}
#[derive(Default, Clone, Copy)]
struct Node {
    key: u32,
    // 非零时为分叉位。叶子仅用第一槽保存有符号绕数。
    bit: u32,
    slots: [u32; 2],
    color: Rgba,
}
struct States<'a> {
    arena: Vec<Node>,
    keys: Vec<u32>,
    leaves: Vec<u32>,
    colors: &'a [[f32; 4]],
    parity: &'a [bool],
}
impl<'a> States<'a> {
    fn new(colors: &'a [[f32; 4]]) -> Result<Self, Error> {
        if colors.len() > u32::MAX as usize {
            return Err(Error::Capacity);
        }
        let mut keys = vec![0; colors.len()];
        paths(&mut keys, 0, 1 << 31);
        Ok(Self {
            arena: vec![Node::default()],
            colors,
            parity: &[],
            keys,
            leaves: vec![0; colors.len()],
        })
    }
    fn push(&mut self, n: Node) -> Result<u32, Error> {
        let id = u32::try_from(self.arena.len()).map_err(|_| Error::Capacity)?;
        self.arena.push(n);
        Ok(id)
    }
    fn update(&mut self, root: u32, layer: usize, winding: i32) -> Result<u32, Error> {
        let key = self.keys[layer];
        // 分叉位严格下降，至多 32 层。仅保存旧根，回程重建修改路径。
        let mut path = [0u32; 32];
        let mut depth = 0;
        let mut root = root;
        let mut child = loop {
            let n = self.arena[root as usize];
            let diff = n.key ^ key;
            if root == 0 || (diff == 0 && n.bit == 0) {
                let mut w = n.slots[0] as i32 + winding;
                // 奇偶层的前缀状态在模二加法下封闭。活动序和编辑差分仍使用有向绕数。
                if self.parity.get(layer) == Some(&true) {
                    w &= 1;
                }
                if w == 0 {
                    break 0;
                }
                // 同层的相同绕数叶可跨任意历史根共享。每层仅留最近一次，按层号直取。
                let prev = self.leaves[layer];
                if prev != 0 && self.arena[prev as usize].slots[0] == w as u32 {
                    break prev;
                }
                let leaf = self.push(Node {
                    key,
                    bit: 0,
                    slots: [w as u32, 0],
                    color: self.colors[layer].map(f64::from),
                })?;
                self.leaves[layer] = leaf;
                break leaf;
            }
            // bit 为二的幂或叶子的零。最高差异位高于分叉位时，必须在旧子树上方分叉。
            path[depth] = root;
            depth += 1;
            root = if (diff >> 1) >= n.bit {
                0
            } else {
                n.slots[usize::from(key & n.bit != 0)]
            };
        };
        for &root in path[..depth].iter().rev() {
            let mut n = self.arena[root as usize];
            let diff = n.key ^ key;
            if (diff >> 1) >= n.bit {
                n = Node {
                    key,
                    bit: 1 << diff.ilog2(),
                    slots: [root; 2],
                    color: [0.; 4],
                };
            }
            let side = usize::from(key & n.bit != 0);
            if child == 0 {
                child = n.slots[1 - side];
                continue;
            }
            n.slots[side] = child;
            let [back, front] = n.slots.map(|i| self.arena[i as usize].color);
            n.color = std::array::from_fn(|i| front[i] + (1. - front[3]) * back[i]);
            child = self.push(n)?;
        }
        Ok(child)
    }
}
#[derive(Default, Clone, Copy)]
struct Prefix {
    root: u32,
    from: i64,
    jump: Rgba,
}
#[derive(Clone, Copy)]
pub(super) enum Geometry<'a> {
    Wall(f64),
    Original(&'a Curve),
}
#[derive(Clone, Copy)]
pub(super) struct Span<'a> {
    pub geometry: Geometry<'a>,
    pub lo: i64,
    pub hi: i64,
    pub jump: Rgba,
}
impl Span<'_> {
    pub(super) fn curve(&self) -> Curve {
        match self.geometry {
            Geometry::Original(c) => *c,
            Geometry::Wall(x) => Curve::line(
                [x, self.lo as f64 / crate::jump_curve::SCALE],
                [x, self.hi as f64 / crate::jump_curve::SCALE],
            ),
        }
    }
}
/// 每次完整准备的实际工作量。只统计单调边之后的事件路径。
#[derive(Default, Clone, Copy, Debug)]
pub struct JumpStats {
    /// 已证明可独立积分的块引用总量。混合帧可同时包含扫描块。
    pub direct_refs: usize,
    /// 局部扫描接管的块数，完整扫描和纯直接积分时为零。
    pub local_tiles: usize,
    /// Mitchell 允许对独立路径块复用已有的路径管线。
    pub paths: bool,
    /// 设备直接排列的块数，位于实例前缀。
    pub rect_tiles: usize,
    /// 单独积分的高密度块数，位于矩形前缀起点。
    pub split_tiles: usize,
    /// 设备排列块中的矩形引用数。
    pub rect_refs: usize,
    /// 从扫描中完全移出的图层数。
    pub rect_layers: usize,
    /// 裁剪后仍需主机扫描的单调边数。
    pub edges: usize,
    /// 非零时表示独立扫描的水平带数。其余扫描计数包含滤波支撑重叠区。
    pub scan_bands: usize,
    /// 相邻边次序证书的求解次数。
    pub certificates: usize,
    /// 同层连续边原位续接次数。
    pub continuations: usize,
    /// 同层反向边相邻插入或移除次数。
    pub paired_events: usize,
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
// 帧中只保存扫描计数，面向外部的快照按需合并任务布局。
#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Counters {
    pub direct_refs: usize,
    pub rect_refs: usize,
    pub rect_layers: usize,
    pub edges: usize,
    pub scan_bands: usize,
    pub certificates: usize,
    pub continuations: usize,
    pub paired_events: usize,
    pub swaps: usize,
    pub updates: usize,
    pub spans: usize,
    pub reduced: usize,
    pub references: usize,
    pub nodes: usize,
}
pub(super) fn sweep<'a>(
    edges: &'a [Edge],
    colors: &[[f32; 4]],
    parity: &[bool],
    stats: &mut Counters,
) -> Result<Vec<Span<'a>>, Error> {
    stats.edges = edges.len();
    scan(
        edges.len(),
        |i| &edges[i],
        colors,
        parity,
        stats,
        0,
        i64::MAX,
    )
}

// 完整扫描直接借用原数组，水平带只借用按原序筛出的边。
pub(super) fn scan<'a>(
    count: usize,
    edge: impl Fn(usize) -> &'a Edge,
    colors: &[[f32; 4]],
    parity: &[bool],
    stats: &mut Counters,
    lo: i64,
    hi: i64,
) -> Result<Vec<Span<'a>>, Error> {
    // 即使浮点误判制造了伪事件，交换数和前缀更新都不能突破二次界。
    let square = count.saturating_mul(count);
    let swap_limit = square.saturating_mul(20);
    let update_limit = square.saturating_mul(4);
    let mut states = States::new(colors)?;
    states.parity = parity;
    let mut prefix = vec![Prefix::default(); count];
    let mut active = Order::default();
    let mut spans = Vec::with_capacity(count);
    // 端点固定且只消费一次。动态树只保存相邻边的可撤销交换事件。
    // 一条左边最多持有一个预约。交换严格早于两端的结束刻度，因此 MAX 可作空值。
    const NONE: i64 = i64::MAX;
    let mut events = BTreeSet::<(i64, usize)>::new();
    let mut next = vec![NONE; count];
    let cancel = |i: usize, next: &mut [i64], events: &mut BTreeSet<(i64, usize)>| {
        if next[i] != NONE {
            events.remove(&(next[i], i));
            next[i] = NONE;
        }
    };
    let mut ends = Vec::with_capacity(2 * count);
    for i in 0..count {
        let e = edge(i);
        ends.push((lo.max(e.start), i * 2));
        ends.push((hi.min(e.end), i * 2 + 1));
    }
    ends.sort_unstable();
    let mut ends = ends.into_iter().peekable();
    // 一个高度内多次查秩和排序时复用曲线横坐标。每条边只保留最后一次求值。
    // 物理裁剪后事件非负，竖边可在全部高度复用一次求值。
    const FIXED: i64 = i64::MIN;
    let mut cache: Vec<_> = (0..count)
        .map(&edge)
        .map(|e| e.curve.wall().map_or((NONE, 0.), |x| (FIXED, x)))
        .collect();
    let mut x_at = |i: usize, t: i64| {
        if cache[i].0 != t && cache[i].0 != FIXED {
            cache[i] = (t, edge(i).curve.x(crate::jump_curve::y_at(t)))
        }
        cache[i].1
    };
    let mut before = |a: usize, b: usize, t| {
        let x = x_at(a, t);
        let y = x_at(b, t);
        x < y || (x == y && a < b)
    };
    let close = |i: usize, p: Prefix, t: i64, spans: &mut Vec<Span<'a>>| -> Result<(), Error> {
        if p.from < t && p.jump != [0.; 4] {
            spans.push(Span {
                geometry: edge(i)
                    .curve
                    .wall()
                    .map_or(Geometry::Original(&edge(i).curve), Geometry::Wall),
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
                    next: &mut [i64],
                    events: &mut BTreeSet<(i64, usize)>,
                    stats: &mut Counters|
     -> Result<(), Error> {
        let Some(i) = active.get(r) else {
            return Ok(());
        };
        cancel(i, next, events);
        if let Some(j) = active.get(r + 1) {
            stats.certificates += 1;
            if let Some(y) = edge(i).next(*edge(j), t, i < j)?
                && y < hi
            {
                next[i] = y;
                events.insert((y, i));
            }
        }
        Ok(())
    };
    let save = |spans: &mut Vec<Span<'a>>,
                p: &mut Prefix,
                i: usize,
                t: i64,
                root: u32,
                new: u32,
                states: &States<'_>,
                stats: &mut Counters|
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
    let mut dirty = Vec::new();
    let mut touched = vec![false; count];
    let mut delta = vec![0i32; colors.len()];
    loop {
        let t = match (ends.peek(), events.first()) {
            (Some(a), Some(b)) => a.0.min(b.0),
            (Some(a), None) => a.0,
            (None, Some(b)) => b.0,
            (None, None) => break,
        };
        start.clear();
        end.clear();
        cross.clear();
        removed.clear();
        ranks.clear();
        dirty.clear();
        while let Some((_, k)) = ends.next_if(|e| e.0 == t) {
            if k & 1 == 0 {
                start.push(k / 2);
            } else {
                end.push(k / 2);
            }
        }
        while events.first().is_some_and(|e| e.0 == t) {
            let (_, id) = events.pop_first().unwrap();
            next[id] = NONE;
            cross.push(id);
        }
        // 孤立顶点只改变一个局部区间。检查相邻次序后，直接保留区间右侧的旧根。
        if cross.is_empty() && start.len() + end.len() == 2 {
            match (end.as_slice(), start.as_slice()) {
                ([i], [j])
                    if edge(*i).layer == edge(*j).layer && edge(*i).winding == edge(*j).winding =>
                {
                    let (i, j) = (*i, *j);
                    let r = active.rank(|a| before(a, i, t - 1));
                    if active.get(r) == Some(i)
                        && (r == 0 || before(active.get(r - 1).unwrap(), j, t))
                        && active.get(r + 1).is_none_or(|a| before(j, a, t))
                    {
                        cancel(i, &mut next, &mut events);
                        close(i, prefix[i], t, &mut spans)?;
                        prefix[j] = Prefix {
                            from: t,
                            ..prefix[i]
                        };
                        active.replace(r, j);
                        for k in r.saturating_sub(1)..=r {
                            renew_at(&active, k, t, &mut next, &mut events, stats)?;
                        }
                        stats.continuations += 1;
                        continue;
                    }
                }
                ([], [a, b])
                    if edge(*a).layer == edge(*b).layer
                        && edge(*a).winding == -edge(*b).winding =>
                {
                    let (i, j) = if before(*a, *b, t) {
                        (*a, *b)
                    } else {
                        (*b, *a)
                    };
                    let r = active.rank(|a| before(a, i, t));
                    if active.get(r).is_none_or(|a| before(j, a, t)) {
                        let root = if r == 0 {
                            0
                        } else {
                            prefix[active.get(r - 1).unwrap()].root
                        };
                        let mid = states.update(root, edge(i).layer, edge(i).winding)?;
                        save(&mut spans, &mut prefix[i], i, t, root, mid, &states, stats)?;
                        save(&mut spans, &mut prefix[j], j, t, mid, root, &states, stats)?;
                        active.insert(r, i);
                        active.insert(r + 1, j);
                        for k in r.saturating_sub(1)..=r + 1 {
                            renew_at(&active, k, t, &mut next, &mut events, stats)?;
                        }
                        stats.paired_events += 1;
                        continue;
                    }
                }
                ([a, b], [])
                    if edge(*a).layer == edge(*b).layer
                        && edge(*a).winding == -edge(*b).winding =>
                {
                    let (i, j) = if before(*a, *b, t - 1) {
                        (*a, *b)
                    } else {
                        (*b, *a)
                    };
                    let r = active.rank(|a| before(a, i, t - 1));
                    if active.get(r) == Some(i)
                        && active.get(r + 1) == Some(j)
                        && (r == 0
                            || active
                                .get(r + 2)
                                .is_none_or(|a| before(active.get(r - 1).unwrap(), a, t)))
                    {
                        for id in [i, j] {
                            cancel(id, &mut next, &mut events);
                            close(id, prefix[id], t, &mut spans)?;
                            active.remove(r);
                        }
                        if r > 0 {
                            renew_at(&active, r - 1, t, &mut next, &mut events, stats)?;
                        }
                        stats.paired_events += 1;
                        continue;
                    }
                }
                _ => {}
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
                let middle = states.update(root, edge(j).layer, edge(j).winding)?;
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

        let mut check = BTreeSet::new();
        for (k, (r, i)) in removed.iter().copied().enumerate() {
            cancel(i, &mut next, &mut events);
            close(i, prefix[i], t, &mut spans)?;
            active.remove(r - k);
            dirty.push((r - k, edge(i).layer, -edge(i).winding));
            if r > k {
                check.insert(r - k - 1);
            }
        }
        // 复合交点的交换次数可达平方级，每个受影响的秩只记一次。
        let mut mark = |r: usize| {
            if !touched[r] {
                touched[r] = true;
                dirty.push((r, 0, 0));
            }
        };
        for &i in &cross {
            let r = active.rank(|j| before(j, i, t - 1));
            if active.get(r) != Some(i) {
                return Err(Error::JumpPredicate);
            }
            check.insert(r);
            mark(r);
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
            mark(r);
            mark(r + 1);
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
        for (r, _, d) in &mut dirty {
            if *d == 0 {
                touched[*r] = false;
            }
            *r += ranks.partition_point(|&x| x <= *r);
        }
        for (k, i) in start.iter().copied().enumerate() {
            let r = ranks[k] + k;
            active.insert(r, i);
            dirty.push((r, edge(i).layer, edge(i).winding));
        }
        dirty.sort_unstable_by_key(|e| e.0);
        // 有序编辑的相邻对也是有序的，只需跳过前一处已处理的邻居。
        let mut first = 0;
        for &(r, _, _) in &dirty {
            for rank in first.max(r.saturating_sub(1))..=r {
                renew_at(&active, rank, t, &mut next, &mut events, stats)?;
            }
            first = r + 1;
        }
        // 非零项计数归零即证明整张差分表恢复为空，不必逐高度重置。
        let mut changed = 0usize;
        let mut r = 0;
        let mut edits = dirty.as_slice();
        while !edits.is_empty() || changed != 0 {
            if changed == 0 {
                r = edits[0].0;
            }
            while let Some(&(pos, layer, d)) = edits.first() {
                if pos != r {
                    break;
                }
                edits = &edits[1..];
                let v = &mut delta[layer];
                changed += usize::from(*v == 0);
                *v += d;
                changed -= usize::from(*v == 0);
            }
            if let Some(i) = active.get(r) {
                let root = if r == 0 {
                    0
                } else {
                    prefix[active.get(r - 1).unwrap()].root
                };
                let new = states.update(root, edge(i).layer, edge(i).winding)?;
                save(&mut spans, &mut prefix[i], i, t, root, new, &states, stats)?;
            } else if changed != 0 {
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
    fn compressed_roots_match_full_reduction_and_survive_edits() {
        fn reduce(colors: &[[f32; 4]], winding: &[i32]) -> Rgba {
            if colors.len() == 1 {
                return if winding[0] == 0 {
                    [0.; 4]
                } else {
                    colors[0].map(f64::from)
                };
            }
            let m = colors.len() / 2;
            let back = reduce(&colors[..m], &winding[..m]);
            let front = reduce(&colors[m..], &winding[m..]);
            std::array::from_fn(|i| front[i] + (1. - front[3]) * back[i])
        }
        for n in [1, 2, 3, 5, 13, 32, 33, 127, 257] {
            let colors: Vec<_> = (0..n)
                .map(|i| [i as f32 * 0.013, 0.03, -0.7, 0.17])
                .collect();
            let mut tree = States::new(&colors).unwrap();
            let mut winding = vec![0; n];
            let mut saved = Vec::new();
            let mut root = 0;
            for d in [1, 1, -1, -1] {
                for i in 0..n {
                    let j = (i * 19) % n;
                    winding[j] += d;
                    root = tree.update(root, j, d).unwrap();
                    saved.push((root, reduce(&colors, &winding)));
                }
            }
            assert_eq!(root, 0);
            for (id, expected) in saved {
                assert_eq!(tree.arena[id as usize].color, expected);
            }
        }
    }
    #[test]
    fn nested_contours_reuse_only_unchanged_prefixes() {
        let wall = |x, y, z, w| Edge {
            curve: Curve::line([x, y], [x, z]),
            layer: 0,
            winding: w,
            start: tick(y),
            end: tick(z),
        };
        let edges = [
            wall(0., 0., 6., 1),
            wall(6., 0., 6., -1),
            wall(2., 1., 3., 1),
            wall(2., 3., 5., 1),
            wall(4., 1., 5., -1),
        ];
        for odd in [false, true] {
            let mut stats = Counters::default();
            let spans = sweep(&edges, &[[0.5; 4]], &[odd], &mut stats).unwrap();
            assert_eq!(stats.continuations, 1);
            assert!(stats.paired_events >= 2);
            for y in [0.5, 1.5, 3., 4.5, 5.5] {
                for x in [-1., 1., 3., 5., 7.] {
                    let got: f64 = spans
                        .iter()
                        .filter(|s| s.lo <= tick(y) && tick(y) < s.hi && s.curve().x(y) > x)
                        .map(|s| s.jump[0])
                        .sum();
                    let hole = odd && x == 3. && (1.0..5.).contains(&y);
                    assert_eq!(
                        got,
                        if (0.0..6.).contains(&x) && !hole {
                            0.5
                        } else {
                            0.
                        }
                    );
                }
            }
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
            let mut stats = Counters::default();
            sweep(&edges, &vec![[0.01; 4]; n], &[], &mut stats).unwrap();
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
            let mut s = Counters::default();
            sweep(&edges, &vec![[0.01; 4]; n], &[], &mut s).unwrap();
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
                colors.push([sample() as f32 / 40., 0., 0., 0.25]);
            }
            let spans = sweep(&edges, &colors, &[], &mut Counters::default()).unwrap();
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
                            rgb = f64::from(c[0]) + (1. - f64::from(c[3])) * rgb;
                        }
                    }
                    let got: f64 = spans
                        .iter()
                        .filter(|p| p.lo <= t && t < p.hi && p.curve().x(y) > x)
                        .map(|p| p.jump[0])
                        .sum();
                    assert!((rgb - got).abs() < 1e-12, "({x},{y}) {got} != {rgb}");
                }
            }
        }
    }
}
