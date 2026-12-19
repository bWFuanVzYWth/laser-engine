//! 按块行限制单调边。自右向左累加完全饱和的 ∫w dy，避免长边向左复制整行。
use crate::{
    Batch, Error, Frame2d, Instance, ReconstructionFilter,
    jump_curve::{Curve, Edge, SCALE},
    jump_sweep::{Counters, Geometry, Rgba, Span, scan},
};
// 一条完全位于单个积分格内的直线，对同行的所有格只贡献两个矩。
// 以左右格壁上整高的等效跳变表示，保持 ∫dy 和 ∫x dy，共用原积分器。
fn cell(s: &Span, step: i64) -> Option<(i64, i64)> {
    if s.hi - s.lo > step {
        return None;
    }
    let curve = s.curve();
    let Curve::Bezier(p) = curve else {
        return None;
    };
    if p.degree != 1 {
        return None;
    }
    let y = s.lo / step;
    if s.hi > (y + 1) * step {
        return None;
    }
    let q = SCALE / step as f64;
    let a = curve.x(s.lo as f64 / SCALE) * q;
    let b = curve.x(s.hi as f64 / SCALE) * q;
    let x = a.min(b).floor() as i64;
    (a.max(b) <= x as f64 + 1.).then_some((x, y))
}
fn fold(spans: &mut Vec<Span>, step: i64) {
    if spans.len() < 64 {
        return;
    }
    // 同格、同序成组。只排序键和片段号，避免重复检索和为单例构造矩。
    let mut keys: Vec<_> = spans
        .iter()
        .enumerate()
        .filter_map(|(i, s)| cell(s, step).map(|key| (key, i)))
        .collect();
    keys.sort_unstable();
    let q = SCALE / step as f64;
    let mut walls = Vec::new();
    let mut folded = false;
    for group in keys.chunk_by(|a, b| a.0 == b.0) {
        if group.len() <= 2 {
            continue;
        }
        folded = true;
        let (x, y) = group[0].0;
        let mut left = [0.; 4];
        let mut right = [0.; 4];
        for &(_, i) in group {
            let s = &mut spans[i];
            let h = (s.hi - s.lo) as f64 / step as f64;
            let a = s.curve().x(s.lo as f64 / SCALE) * q - x as f64;
            let b = s.curve().x(s.hi as f64 / SCALE) * q - x as f64;
            let t = 0.5 * (a + b);
            for k in 0..4 {
                let v = s.jump[k] * h;
                left[k] += v * (1. - t);
                right[k] += v * t;
            }
            s.hi = s.lo;
        }
        let lo = y * step;
        for (wall, jump) in [(x, left), (x + 1, right)] {
            if jump != [0.; 4] {
                walls.push(Span {
                    geometry: Geometry::Wall(wall as f64 / q),
                    lo,
                    hi: lo + step,
                    jump,
                });
            }
        }
    }
    if folded {
        spans.retain(|s| s.lo < s.hi);
        spans.append(&mut walls);
    }
}
// 竖边只需要 left。其余控制点集中在当前行，活动集移动不复制整条曲线。
struct Row {
    curve: usize,
    lo: f64,
    hi: f64,
    left: f64,
    jump: Rgba,
}
const WALL: usize = usize::MAX;
fn pack(words: &mut Vec<u32>, curves: &[Curve], e: &Row, x: f64, y: f64, lines: bool) {
    if e.curve == WALL {
        let u = ((e.left - x) as f32).to_bits();
        if !lines {
            words.push(1);
        }
        words.extend([
            u,
            ((e.lo - y) as f32).to_bits(),
            u,
            ((e.hi - y) as f32).to_bits(),
        ]);
        if !lines {
            words.extend([0; 4]);
        }
        words.extend(e.jump.map(|v| (v as f32).to_bits()));
        return;
    }
    let mut data = [0f32; 8];
    let kind = match curves[e.curve] {
        Curve::Bezier(p) => {
            for j in 0..=p.degree {
                data[j * 2] = (p.points[j][0] - x) as f32;
                data[j * 2 + 1] = (p.points[j][1] - y) as f32;
            }
            p.degree as u32
        }
        Curve::Arc([cx, cy], radius, sign) => {
            data = [
                (cx - x) as f32,
                (cy - y) as f32,
                radius as f32,
                sign as f32,
                (e.lo - y) as f32,
                (e.hi - y) as f32,
                0.,
                0.,
            ];
            0
        }
    };
    if lines {
        words.extend(data[..4].iter().map(|v| v.to_bits()));
    } else {
        words.push(kind);
        words.extend(data.map(f32::to_bits));
    }
    words.extend(e.jump.map(|v| (v as f32).to_bits()));
}
// 以起点分位数近似均分工作。边界落在完整像素上，长边只借用原始曲线。
// 交叠过大的分区直接放弃，保证所有带的二次预算之和不超过原预算。
pub(super) fn bands(
    f: &mut Frame2d,
    extent: [u32; 2],
    edges: &[Edge],
    colors: &[[f32; 4]],
    parity: &[bool],
    rects: &crate::jump_rect::Rectangles,
) -> Result<bool, Error> {
    if cfg!(target_family = "wasm")
        || edges.len() < 10000
        || colors.len() > edges.len()
        || !f.device_bins
        || f.cache_enabled
        || f.filter != ReconstructionFilter::Mitchell
    {
        return Ok(false);
    }
    let start = f.profile.as_ref().map(|_| std::time::Instant::now());
    // 两像素覆盖 Mitchell 的 1.5 像素支撑，外侧多留两个子格，
    // 防止截短的端段因同格折叠改变边界内的表示。
    const HALO: i64 = 2 * SCALE as i64;
    const N: usize = 8;
    const STEP: i64 = 16 * crate::jump_curve::SCALE as i64;
    // 只按屏幕块行统计起点。单次前缀扫描得到与全量排序相同的分位数。
    let nrows = extent[1].div_ceil(16) as usize;
    if nrows > edges.len() {
        return Ok(false);
    }
    let mut starts = vec![0usize; nrows + 1];
    for e in edges {
        starts[(e.start / STEP) as usize] += 1;
    }
    let mut cuts = [0; N + 1];
    let mut k = 1;
    let mut sum = 0;
    for (row, n) in starts.into_iter().enumerate() {
        sum += n;
        while k < N && sum > k * edges.len() / N {
            cuts[k] = row as i64 * STEP;
            k += 1;
        }
    }
    cuts[N] = i64::MAX;
    if cuts.windows(2).any(|w| w[0] >= w[1]) {
        return Ok(false);
    }
    let mut groups: [Vec<&Edge>; N] = std::array::from_fn(|_| Vec::with_capacity(edges.len() / N));
    let mut extra = edges.len() / 4;
    for e in edges {
        let first = cuts[1..].partition_point(|&c| c <= e.start - HALO);
        let last = cuts[1..].partition_point(|&c| c < e.end + HALO);
        if last - first > extra {
            return Ok(false);
        }
        extra -= last - first;
        for g in &mut groups[first..=last] {
            g.push(e);
        }
    }
    if groups.iter().any(|g| g.len() > edges.len() / 2) {
        return Ok(false);
    }
    if let Some(p) = &mut f.profile {
        p.partition = crate::elapsed(start);
    }
    std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for (k, group) in groups.iter().enumerate() {
            let (lo, hi) = (cuts[k], cuts[k + 1]);
            let task = move || -> Result<_, Error> {
                let range = (lo / STEP) as usize
                    ..((hi / STEP) as usize).min(extent[1].div_ceil(16) as usize);
                let timer = start.map(|_| std::time::Instant::now());
                let mut st = Counters::default();
                let mut spans = scan(
                    group.len(),
                    |i| group[i],
                    colors,
                    parity,
                    &mut st,
                    (lo - HALO).max(0),
                    hi.saturating_add(HALO),
                )?;
                let scan = crate::elapsed(timer);
                let mut words = Vec::with_capacity(spans.len() * 8);
                let mut instances = Vec::new();
                let mut tiles = crate::tiles::Tiles::default();
                let mut pairs = 0;
                rows(
                    Output {
                        words: &mut words,
                        instances: &mut instances,
                        tiles: &mut tiles,
                        jump_stats: &mut st,
                        filter: ReconstructionFilter::Mitchell,
                        device: true,
                    },
                    extent,
                    &mut spans,
                    false,
                    rects,
                    range,
                    &mut pairs,
                )?;
                let timing = crate::BandProfile {
                    edges: group.len(),
                    refs: st.references,
                    updates: st.updates,
                    swaps: st.swaps,
                    scan,
                    pack: crate::elapsed(timer) - scan,
                };
                Ok((words, instances, tiles.data, pairs, st, timing))
            };
            // 最后一带交给调用线程。无法创建线程时仅就地执行该带，绝不重扫。
            let handle = if k + 1 == N {
                None
            } else {
                std::thread::Builder::new().spawn_scoped(scope, task).ok()
            };
            tasks.push(match handle {
                Some(h) => Ok(h),
                None => Err(task()),
            });
        }
        let mut parts = Vec::new();
        for task in tasks {
            parts.push(match task {
                Ok(h) => h.join().unwrap()?,
                Err(done) => done?,
            });
        }
        if let Some(p) = &mut f.profile {
            p.parallel = crate::elapsed(start) - p.partition;
        }
        let extra: usize = parts.iter().map(|part| part.0.len()).sum();
        crate::check_len::<u32>(f.words.len() + extra)?;
        f.words.reserve(extra);
        let stats = &mut f.jump_stats;
        stats.edges = edges.len();
        stats.scan_bands = N;
        let mut pairs = rects.pairs;
        for (mut words, mut instances, mut headers, size, st, timing) in parts {
            if let Some(p) = &mut f.profile {
                p.bands.push(timing);
            }
            crate::check_len::<Instance>(f.instances.len() + instances.len())?;
            crate::check_len::<[u32; 2]>(pairs + size)?;
            // 设备路径只含连续记录，块表、背景及子行目录各平移一次。
            let base = f.words.len() as u32;
            for item in &mut instances {
                let addr = item.params[1].to_bits();
                let bg = &mut words[addr as usize + 1];
                if *bg != u32::MAX {
                    *bg += base;
                }
                item.params[1] = f32::from_bits(addr + base);
                let slot = item.rect[3].to_bits();
                if slot != 0 {
                    item.rect[3] = f32::from_bits(slot + pairs as u32);
                }
            }
            pairs += size;
            f.words.append(&mut words);
            f.instances.append(&mut instances);
            f.tiles.data.append(&mut headers);
            stats.continuations += st.continuations;
            stats.paired_events += st.paired_events;
            stats.updates += st.updates;
            stats.certificates += st.certificates;
            stats.swaps += st.swaps;
            stats.nodes += st.nodes;
            stats.spans += st.spans;
            stats.reduced += st.reduced;
            stats.references += st.references;
        }
        finish(f, extent, pairs)?;
        if let Some(p) = &mut f.profile {
            p.merge = crate::elapsed(start) - p.partition - p.parallel;
        }
        Ok(true)
    })
}

pub(super) fn build(
    f: &mut Frame2d,
    extent: [u32; 2],
    spans: &mut Vec<Span>,
    local: bool,
    rects: &crate::jump_rect::Rectangles,
) -> Result<(), Error> {
    let mut pairs = rects.pairs;
    rows(
        Output {
            words: &mut f.words,
            instances: &mut f.instances,
            tiles: &mut f.tiles,
            jump_stats: &mut f.jump_stats,
            filter: f.filter,
            device: f.device_bins && !f.cache_enabled,
        },
        extent,
        spans,
        local,
        rects,
        0..extent[1].div_ceil(16) as usize,
        &mut pairs,
    )?;
    if local {
        return Ok(());
    }
    finish(f, extent, pairs)
}

// 块行只持有其输出，不可见路径缓存、资源身份和上次提交的设备状态。
struct Output<'a> {
    words: &'a mut Vec<u32>,
    instances: &'a mut Vec<Instance>,
    tiles: &'a mut crate::tiles::Tiles,
    jump_stats: &'a mut Counters,
    filter: ReconstructionFilter,
    device: bool,
}
// 沿用事件的 Q26 高度。左闭右开，负起点裁到第 0 行，再由调用者限制到当前分带。
fn tile_rows(lo: i64, hi: i64, halo: i64) -> std::ops::Range<usize> {
    const STEP: u64 = 16 * SCALE as u64;
    let first = (lo.max(halo) - halo) as u64 / STEP;
    let end = (hi.saturating_add(halo).max(0) as u64).div_ceil(STEP);
    first as usize..end as usize
}

fn rows(
    f: Output<'_>,
    extent: [u32; 2],
    spans: &mut Vec<Span>,
    local: bool,
    rects: &crate::jump_rect::Rectangles,
    range: std::ops::Range<usize>,
    pairs: &mut usize,
) -> Result<(), Error> {
    let [cols, _] = extent.map(|d| d.div_ceil(16) as usize);
    let (halo, q) = if f.filter == ReconstructionFilter::Box {
        (0., 1)
    } else {
        (1.5, 4)
    };
    let device = f.device && !local && q == 4;

    fold(spans, SCALE as i64 / q);
    f.jump_stats.reduced = spans.len();
    let height = if q == 1 { 16 } else { 76 };
    let mut by_row: Vec<Vec<_>> = (range.clone()).map(|_| Vec::new()).collect();
    let halo_ticks = (halo * SCALE) as i64;
    // 跨行只复制引用。裁短后的完整控制点仅在当前块行存活。
    for s in spans.iter() {
        let rows = tile_rows(s.lo, s.hi, halo_ticks);
        for row in by_row
            .iter_mut()
            .take(rows.end.saturating_sub(range.start))
            .skip(rows.start.saturating_sub(range.start))
        {
            row.push(s);
        }
    }
    let mut columns: Vec<Vec<Row>> = (0..cols).map(|_| Vec::new()).collect();
    let mut active = Vec::new();
    let mut curves = Vec::new();
    let mut lists: [Vec<u32>; 76] = std::array::from_fn(|_| Vec::new());
    for (j, row) in range.zip(by_row) {
        if row.is_empty() {
            continue;
        }
        // 整行边界以外为透明。避免累加尾差使视口左侧生成空块。
        curves.clear();
        let mut left = cols;
        let mut right = 0;
        let y = (j * 16) as f64;
        for s in row {
            let a = s.lo as f64 / SCALE;
            let b = s.hi as f64 / SCALE;
            let lo = a.max(y - halo);
            let hi = b.min(y + 16. + halo);
            if lo >= hi {
                continue;
            }
            // 切段已反解两个端点参数。按切段端点取单调范围，避免再次求根。
            let (curve, xmin, xmax, visible) = match s.geometry {
                Geometry::Wall(x) => (WALL, x, x, x > 0.),
                Geometry::Original(c) => {
                    let part = c.section(lo, hi);
                    let (xmin, xmax) = match part {
                        Curve::Bezier(p) => p.bounds(0),
                        Curve::Arc(..) => {
                            let a = part.x(lo);
                            let b = part.x(hi);
                            (a.min(b), a.max(b))
                        }
                    };
                    let id = curves.len();
                    curves.push(part);
                    (id, xmin, xmax, xmin > 0. || part.x(lo).max(part.x(hi)) > 0.)
                }
            };
            let col = (((xmax + halo) / 16.) as usize).min(cols - 1);
            left = left.min(((xmin - halo) / 16.) as usize);
            right = right.max(col);
            if visible {
                columns[col].push(Row {
                    curve,
                    lo,
                    hi,
                    left: xmin,
                    jump: s.jump,
                });
            }
        }
        let mut bg = [[0.; 4]; 76];
        // 只遇到贯穿块行的边时保留一个背景值。首次部分覆盖时再展开。
        let mut uniform = true;
        // 本行背景只在某条边离开活动集时变化，连续块复用同一份子行表。
        let mut background = None;
        let mut constant = true;
        let mut run: Option<usize> = None;
        active.clear();
        for i in (left..=right).rev() {
            let x = (i * 16) as f64;
            active.append(&mut columns[i]);
            let before = active.len();
            active.retain(|e| {
                if e.left < x + 16. + halo {
                    return true;
                }
                if uniform {
                    if e.lo <= y - halo && e.hi >= y + 16. + halo {
                        for (v, d) in bg[0].iter_mut().zip(e.jump) {
                            *v += d;
                        }
                        return false;
                    }
                    let c = bg[0];
                    bg[1..height].fill(c);
                    uniform = false;
                }
                let first = ((e.lo - y + halo) * q as f64) as usize;
                let end = (((e.hi - y + halo) * q as f64).ceil() as usize).min(height);
                for (k, c) in bg.iter_mut().enumerate().take(end).skip(first) {
                    let a = y - halo + k as f64 / q as f64;
                    let dy = (e.hi.min(a + 1. / q as f64) - e.lo.max(a)).max(0.) * q as f64;
                    for (v, d) in c.iter_mut().zip(e.jump) {
                        *v += d * dy;
                    }
                }
                false
            });
            if before != active.len() || !active.is_empty() {
                run = None;
            }
            if before != active.len() {
                background = None;
                constant = uniform || bg[..height].iter().all(|v| *v == bg[0]);
            }
            if rects.owns(j * cols + i) {
                run = None;
                continue;
            }
            if active.is_empty() && constant && bg[0] == [0.; 4] {
                continue;
            }
            // 右侧贡献未变且本块无活动边，整个区间的所有列具有相同支撑。
            if device && active.is_empty() {
                if let Some(id) = run {
                    f.instances[id].rect[0] = x as f32;
                    f.instances[id].rect[2] += 16.;
                    f.tiles.data[4 * id] = x as u32;
                    continue;
                }
                run = Some(f.instances.len());
            }
            // 饱和项仍需穿过独立块传给左侧。只在累加后筛选输出。
            if local {
                let dest = f.tiles.offsets[j * cols + i];
                if dest == 0 {
                    continue;
                }
                f.tiles.data[dest as usize] = f.instances.len() as u32;
            }
            let words = &mut *f.words;
            let bg_addr = if constant {
                // 常量由实例颜色携带。
                u32::MAX
            } else if let Some(offset) = background {
                offset
            } else {
                crate::check_len::<u32>(words.len() + height * 4)?;
                let offset = words.len() as u32;
                for rgba in &bg[..height] {
                    words.extend(rgba.map(|v| (v as f32).to_bits()));
                }
                background = Some(offset);
                offset
            };
            let table = words.len();
            let lines = !active.is_empty()
                && active.iter().all(|e| {
                    e.curve == WALL || matches!(curves[e.curve], Curve::Bezier(p) if p.degree == 1)
                });
            let stride = if lines { 8 } else { 13 };
            // 表头的最高位表示子行索引，次高位表示纯直线。
            // 以下 30 位保存条数或绝对字偏移。单缓冲上限保证标志位空闲。
            let flag = u32::from(lines) << 30;
            crate::check_len::<u32>(table + 2 + stride * active.len())?;
            crate::check_len::<Instance>(f.instances.len() + 1)?;
            words.extend([flag | active.len() as u32, bg_addr]);
            let base = words.len();
            for e in &active {
                pack(words, &curves, e, x, y, lines)
            }
            // 高密度短片段只发给相交子行。限制额外表长，整高长边仍用连续布局。
            let mut scratch = 0;
            if device && active.len() >= 16 {
                // 每个子行一个长度，之后每 32 个候选至多产生一对掩码和起点。
                let size = height * (1 + active.len().div_ceil(32));
                crate::check_len::<[u32; 2]>(*pairs + size)?;
                scratch = (*pairs + 1) as u32;
                *pairs += size;
            } else if active.len() >= 16 {
                let mut extra = height + 1;
                for list in &mut lists[..height] {
                    list.clear()
                }
                for (id, e) in active.iter().enumerate() {
                    let a = ((e.lo - y + halo) * q as f64) as usize;
                    let b = (((e.hi - y + halo) * q as f64).ceil() as usize).min(height);
                    extra += b - a;
                    if extra > active.len() * 6 {
                        break;
                    }
                    for list in &mut lists[a..b] {
                        list.push((base + stride * id) as u32)
                    }
                }
                if extra <= active.len() * 6 && words.len() + extra <= crate::MAX_WORDS {
                    let index = words.len();
                    words[table] = 0x8000_0000 | flag | index as u32;
                    words.resize(index + height + 1, 0);
                    for (k, list) in lists[..height].iter().enumerate() {
                        words[index + k] = words.len() as u32;
                        words.extend_from_slice(list);
                    }
                    words[index + height] = words.len() as u32;
                }
            }
            f.jump_stats.references += active.len();
            let flat_y = constant
                && active.iter().all(|e| {
                    (e.curve == WALL || curves[e.curve].wall().is_some())
                        && e.lo <= y - halo
                        && e.hi >= y + 16. + halo
                });
            f.instances.push(Instance {
                rect: [
                    x as f32,
                    y as f32,
                    16.,
                    if device { f32::from_bits(scratch) } else { 16. },
                ],
                color: bg[0].map(|v| v as f32),
                params: [
                    4.,
                    f32::from_bits(table as u32),
                    u8::from(active.is_empty()) as f32,
                    u8::from(flat_y) as f32,
                ],
            });
            if !local {
                f.tiles.data.extend([x as u32, y as u32, 0, 0]);
            }
        }
    }
    Ok(())
}

fn finish(f: &mut Frame2d, extent: [u32; 2], pairs: usize) -> Result<(), Error> {
    let device = f.device_bins && !f.cache_enabled && f.filter == ReconstructionFilter::Mitchell;
    let n = f.instances.len() as u32;
    if device && n > 0 {
        // 六对间接参数，每槽一对局部秩和两列互斥输出，每组一对前缀。
        let size = crate::layout::bin_bytes(n) as usize / 4 + 2 * pairs;
        crate::check_len::<u32>(size)?;
        f.device_words = size as u32;
    }
    f.tiles.count = n;
    let stride = crate::layout::stride(n as usize, 1);
    f.tiles.stride = stride;
    let bounds = [0., 0., extent[0] as f32, extent[1] as f32];
    for (i, h) in f.tiles.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        h[2] = 4 * n + 4 + i as u32 * stride;
        h[3] = h[2] + stride;
    }
    if n != 0 {
        f.batches.push(Batch {
            clip: [0, 0, extent[0], extent[1]],
            bounds,
            range: 0..n,
        });
        f.tiles.data.extend(bounds.map(f32::to_bits));
        if stride == 1 {
            f.tiles.data.extend(0..n);
        } else {
            f.tiles.data.extend((0..n).flat_map(|i| [i, 4 * n]));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn row_support_uses_half_open_ticks() {
        let step = 16 * SCALE as i64;
        for halo in [0, 3 * SCALE as i64 / 2] {
            assert_eq!(tile_rows(0, 1, halo), 0..1);
            assert_eq!(tile_rows(step + halo, 2 * step - halo, halo), 1..2);
            assert_eq!(tile_rows(step + halo - 1, 2 * step - halo + 1, halo), 0..3);
            let last = 135 * step;
            assert_eq!(tile_rows(last - 1, last, halo).start, 134);
            assert_eq!(
                tile_rows(last - 1, last, halo).end,
                135 + usize::from(halo > 0)
            );
        }
    }

    #[test]
    fn excessive_band_overlap_leaves_the_frame_untouched() {
        let mut frame = Frame2d {
            device_bins: true,
            filter: ReconstructionFilter::Mitchell,
            ..Default::default()
        };
        let mut edges = Vec::new();
        for i in 0..5000 {
            let y = (i % 900) as f64;
            for (x, winding) in [(1., -1), (2., 1)] {
                edges.push(Edge {
                    curve: Curve::line([x, y], [x, 1000.]),
                    layer: i,
                    winding,
                    start: crate::jump_curve::tick(y),
                    end: crate::jump_curve::tick(1000.),
                });
            }
        }
        assert!(
            !bands(
                &mut frame,
                [32, 1024],
                &edges,
                &vec![[0.1; 4]; 5000],
                &[],
                &Default::default()
            )
            .unwrap()
        );
        assert_eq!(frame.jump_stats.scan_bands, 0);
        assert!(
            frame.words.is_empty() && frame.instances.is_empty() && frame.tiles.data.is_empty()
        );
    }

    #[test]
    fn shared_background_and_indexed_lines_keep_their_addresses() {
        for filter in [ReconstructionFilter::Mitchell, ReconstructionFilter::Box] {
            let mut f = Frame2d::default();
            f.set_filter(filter);
            let mut spans = Vec::new();
            for i in 0..30 {
                for (x, d) in [(2., -1.), (94., 1.)] {
                    spans.push(Span {
                        geometry: Geometry::Wall(x),
                        lo: (i as f64 * 0.5 * SCALE) as i64,
                        hi: ((i as f64 + 1.) * 0.5 * SCALE) as i64,
                        jump: [d; 4],
                    });
                }
            }
            build(&mut f, [96, 16], &mut spans, false, &Default::default()).unwrap();
            assert_eq!(f.instances.len(), 6);
            let tables: Vec<_> = f
                .instances
                .iter()
                .map(|it| it.params[1].to_bits() as usize)
                .collect();
            let tag = f.words[tables[0]];
            assert_eq!(tag >> 30, 3);
            let index = (tag & 0x3fff_ffff) as usize;
            assert_eq!(index, tables[0] + 2 + 30 * 8);
            let height = if filter == ReconstructionFilter::Box {
                16
            } else {
                76
            };
            let refs = &f.words[f.words[index] as usize..f.words[index + height] as usize];
            let repeats = if height == 16 { 1 } else { 2 };
            assert_eq!(refs.len(), 30 * repeats);
            for (i, &addr) in refs.iter().enumerate() {
                assert_eq!(addr as usize, tables[0] + 2 + (i / repeats) * 8);
            }
            let bg = f.words[tables[1] + 1];
            assert_ne!(bg, u32::MAX);
            assert!(tables[2..].iter().all(|&t| f.words[t + 1] == bg));
        }
    }
    #[test]
    fn wall_moments_preserve_all_columns_including_saturated_ones() {
        for step in [SCALE as i64, SCALE as i64 / 4] {
            let mut curves = Vec::new();
            let mut spans = Vec::new();
            for i in 0..96 {
                let q = step as f64 / SCALE;
                let lo = step * (i % 2) + step * (i % 8) / 16;
                let hi = lo + step / 2;
                let x = (i % 3) as f64;
                let u = (i % 16) as f64 / 16.;
                let a = [(x + u) * q, lo as f64 / SCALE];
                let b = [(x + 1. - u) * q, hi as f64 / SCALE];
                curves.push((Curve::line(a, b), lo, hi, i));
            }
            for &(ref curve, lo, hi, i) in &curves {
                spans.push(Span {
                    geometry: Geometry::Original(curve),
                    lo,
                    hi,
                    jump: [0.5, -0.25, (i % 5) as f64, -0.75],
                });
            }
            let sample = |s: &[Span], x: i64, y: i64, k: usize| -> f64 {
                s.iter()
                    .filter(|p| p.lo / step == y)
                    .map(|p| {
                        let a = p.curve().x(p.lo as f64 / SCALE);
                        let b = p.curve().x(p.hi as f64 / SCALE);
                        let fraction =
                            ((a + b) * 0.5 * SCALE / step as f64 - x as f64).clamp(0., 1.);
                        fraction * (p.hi - p.lo) as f64 / step as f64 * p.jump[k]
                    })
                    .sum()
            };
            let original = spans.clone();
            fold(&mut spans, step);
            assert_eq!(spans.len(), 12);
            for y in 0..2 {
                for x in -1..4 {
                    for k in 0..4 {
                        assert_eq!(sample(&original, x, y, k), sample(&spans, x, y, k));
                    }
                }
            }
        }
    }
}
