//! 四边形属性编码、材质分段和区块 BLAS 上传。SBT 目录与材质图集按代冻结。
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub use crate::DecodeKey;
mod opacity {
    // Vulkan 的四态 opacity micromap 特殊索引。
    pub const OPAQUE: u32 = (-2i32) as u32;
    pub const UNKNOWN: u32 = (-4i32) as u32;
    #[cfg(test)]
    pub const TRANSPARENT: u32 = (-1i32) as u32;
}
/// 决定顶点附加列和透明面覆盖规则，必须与同代命中程序一致。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    PathTraced,
    /// 分层合成时把半透明面交给 any-hit。无需为每个面附加顶点列。
    Layered,
}

// 与 emitter.slang 对齐，每面四个 xyz 顶点和一个线性发光强度。
const PT_ATTRIBUTE_WORDS: usize = 13;

fn append_pt_attributes(words: &mut Vec<u32>, points: &[[[f32; 3]; 4]], emission: &[f32]) {
    for (i, point) in points.iter().enumerate() {
        words.extend_from_slice(bytemuck::cast_slice(point));
        words.push(emission.get(i).copied().unwrap_or(0.).to_bits());
    }
}

impl Layout {
    /// PT 在 UV 列后为每个 quad 写入四个原始顶点和线性发光强度。空发光列表示全暗。
    pub fn quad_attributes(
        self,
        points: &[[[f32; 3]; 4]],
        words: Vec<u32>,
        emission: &[f32],
    ) -> Result<Vec<u32>> {
        self.quad_attributes_prefixed(points, words, emission, 0)
    }

    // 单段静态 BLAS 直接在最终属性缓冲中预留段头。
    fn quad_attributes_prefixed(
        self,
        points: &[[[f32; 3]; 4]],
        words: Vec<u32>,
        emission: &[f32],
        prefix_words: usize,
    ) -> Result<Vec<u32>> {
        if self == Self::PathTraced {
            let n = points.len();
            let end = 1 + 9 * n;
            if words.first() != Some(&u32::try_from(n)?)
                || end > words.len()
                || !emission.is_empty() && emission.len() != n
            {
                return Err("invalid quad attributes".into());
            }
            let mut packed =
                Vec::with_capacity(prefix_words + words.len() + PT_ATTRIBUTE_WORDS * n);
            packed.resize(prefix_words, 0);
            packed.extend_from_slice(&words[..end]);
            append_pt_attributes(&mut packed, points, emission);
            packed.extend_from_slice(&words[end..]);
            return Ok(packed);
        }
        if prefix_words == 0 {
            return Ok(words);
        }
        let mut packed = Vec::with_capacity(prefix_words + words.len());
        packed.resize(prefix_words, 0);
        packed.extend(words);
        Ok(packed)
    }
}

use glam::Vec3;
use laser_vulkan::{LightQuad, RayDispatch, RayGeometry};

use std::collections::BTreeSet;

pub const CUTOUT: u32 = 1 << 24;
const SINGLE_SIDED: u32 = 1 << 25;
pub const TILED: u32 = 1 << 26;
pub const OVERLAY: u32 = 1 << 27;
pub const TRANSLUCENT: u32 = 1 << 28;

type Quad = [[f32; 3]; 4];

impl Layout {
    fn alpha_test_mask(self) -> u32 {
        match self {
            Self::PathTraced => CUTOUT,
            Self::Layered => CUTOUT | TRANSLUCENT,
        }
    }

    /// 全段无需软件裁背或 alpha 判定时，Vulkan 可直接接受交点，仍由 closest-hit 计算折射。
    pub fn opaque_quads(self, flags: &[u32]) -> bool {
        let mask = self.alpha_test_mask() | SINGLE_SIDED;
        flags.iter().all(|f| f & mask == 0)
    }
}

/// 按实际两个三角形的面积建立发光面目录，保持与局部 BLAS 相同的面编号。
pub fn quad_lights(points: &[Quad], emission: &[f32], flags: &[u32]) -> Vec<LightQuad> {
    points
        .iter()
        .zip(emission)
        .enumerate()
        .zip(flags)
        .filter_map(|((i, (&vertices, &level)), &flags)| light_quad(i, vertices, level, flags))
        .collect()
}

fn light_quad(index: usize, vertices: Quad, emission: f32, flags: u32) -> Option<LightQuad> {
    if emission <= 0. {
        return None;
    }
    let [a, b, c, d] = vertices.map(Vec3::from);
    let area = 0.5 * ((b - a).cross(c - a).length() + (c - a).cross(d - a).length());
    let power = area * emission;
    (power > 0. && power.is_finite()).then_some(LightQuad {
        vertices,
        quad: index as u32,
        power,
        user_data: flags & SINGLE_SIDED,
    })
}

// 段内每面使用相同的分桶和透明度处理；UV 规则地址和纹理坐标仍逐面保留。
struct FaceRun {
    range: std::ops::Range<usize>,
    key: DecodeKey,
    single: bool,
    dielectric: bool,
    mixed: bool,
    rule_len: usize,
}

fn visit_faces(
    n: usize,
    words: &[u32],
    cull_back: bool,
    atlas: Option<&voxel_material::Atlas>,
    emission: &[f32],
    mut visit: impl FnMut(FaceRun),
) -> Result<()> {
    if words.first() != Some(&u32::try_from(n)?) || words.len() < 1 + 9 * n {
        return Err("invalid static quad columns".into());
    }
    let (flags, records) = words[1..].split_at(n);
    let (records, rules) = records.split_at(8 * n);
    decode_faces(
        0, flags, records, rules, cull_back, atlas, emission, &mut visit,
    )
}

// 一段连续面只依赖局部 UV、只读规则与图集。段首重新解码首条规则即可独立执行。
fn decode_faces(
    base: usize,
    flags: &[u32],
    records: &[u32],
    rules: &[u32],
    cull_back: bool,
    atlas: Option<&voxel_material::Atlas>,
    emission: &[f32],
    mut visit: impl FnMut(FaceRun),
) -> Result<()> {
    let mut last = None;
    let mut pending: Option<FaceRun> = None;
    for (local, (&flags, uv)) in flags.iter().zip(records.as_chunks::<8>().0).enumerate() {
        let index = base + local;
        let (key, rule_len, mask, overlay_light) = if flags & TILED == 0 {
            (
                DecodeKey::BLOCK,
                0,
                atlas.map_or(0, |a| {
                    a.quad_features(std::array::from_fn(|i| {
                        [f32::from_bits(uv[2 * i]), f32::from_bits(uv[2 * i + 1])]
                    }))
                }),
                false,
            )
        } else {
            let address = uv[0] as usize;
            let overlay = flags & OVERLAY != 0;
            if let Some((previous, decoded)) = last
                && previous == (address, overlay)
            {
                decoded
            } else {
                let rule = rules.get(address..).ok_or("invalid tiled surface offset")?;
                let (key, len, mask) = DecodeKey::analyze_tile(rule, overlay, atlas)
                    .ok_or("invalid tiled surface UV rule")?;
                let decoded = (key, len, mask, overlay && rule[1] >> 24 > 1);
                last = Some(((address, overlay), decoded));
                decoded
            }
        };
        let key = if atlas.is_some() {
            key.with_material(
                mask,
                flags >> 29 == 7,
                overlay_light || emission.get(index).is_some_and(|v| *v > 0.),
            )
        } else {
            key
        };
        let dielectric =
            flags & TRANSLUCENT != 0 || mask & voxel_material::features::DIELECTRIC != 0;
        let mixed =
            flags & TRANSLUCENT == 0 && mask & voxel_material::features::NON_DIELECTRIC != 0;
        let single = cull_back && flags & SINGLE_SIDED != 0;
        if let Some(run) = pending.as_mut()
            && (run.key, run.single, run.dielectric, run.mixed, run.rule_len)
                == (key, single, dielectric, mixed, rule_len)
        {
            run.range.end = index + 1;
            continue;
        }
        if let Some(run) = pending.replace(FaceRun {
            range: index..index + 1,
            key,
            single,
            dielectric,
            mixed,
            rule_len,
        }) {
            visit(run);
        }
    }
    if let Some(run) = pending {
        visit(run);
    }
    Ok(())
}

/// 按实际 quad 引用的规则收集解码键。回放据此创建与生产相同的命中程序。
pub fn static_decode_keys(n: usize, attributes: &[u32]) -> Result<Vec<DecodeKey>> {
    material_keys(n, attributes, None, &[])
}

/// 生成此几何引用的有序 SBT 键集合，材质目录与发光列必须与上传代一致。
pub fn material_keys(
    n: usize,
    attributes: &[u32],
    atlas: Option<&voxel_material::Atlas>,
    emission: &[f32],
) -> Result<Vec<DecodeKey>> {
    let mut keys = BTreeSet::new();
    visit_faces(n, attributes, false, atlas, emission, |face| {
        keys.insert(face.key);
    })?;
    Ok(keys.into_iter().collect())
}

struct Mesh {
    emission: Vec<f32>,
    positions: Vec<Quad>,
    words: Vec<u32>,
    indices: Vec<u32>,
}

// 实例裁背只适用于全单面的 section。混合 section 的单面候选须交给 any-hit。
fn static_opacity_indices(
    mode: Layout,
    flags: &[u32],
    hardware_cull: bool,
    indices: &mut Vec<u32>,
) {
    let alpha = mode.alpha_test_mask();
    let needs_shader = |f: u32| f & alpha != 0 || (!hardware_cull && f & SINGLE_SIDED != 0);
    if indices.is_empty() {
        if flags.iter().all(|&f| needs_shader(f)) || mode.opaque_quads(flags) {
            return;
        }
        indices.reserve(2 * flags.len());
        for &f in flags {
            indices.extend(
                [if needs_shader(f) {
                    opacity::UNKNOWN
                } else {
                    opacity::OPAQUE
                }; 2],
            );
        }
    } else {
        for (&f, pair) in flags.iter().zip(indices.chunks_exact_mut(2)) {
            for index in pair {
                if !needs_shader(f) && *index == opacity::UNKNOWN {
                    *index = opacity::OPAQUE;
                } else if !hardware_cull && f & SINGLE_SIDED != 0 && *index == opacity::OPAQUE {
                    *index = opacity::UNKNOWN;
                }
            }
        }
    }
}

// 同一加权 UV 规则的叶节点由同一 sprite 生成。首个叶子的中心位于该 sprite 内。
fn tile_pixel(mut node: &[u32]) -> [u32; 2] {
    while node[0] != 0 {
        node = if node[0] == 2 {
            &node[1..]
        } else {
            &node[node[3] as usize..]
        };
    }
    if node[1] & 2 != 0 {
        let (a, b) = (node[2], node[3]);
        [((a & 65535) + (b & 65535)) / 2, ((a >> 16) + (b >> 16)) / 2]
    } else {
        [node[2], node[3]]
    }
}
fn tile_emission(atlas: &voxel_material::Atlas, node: &[u32]) -> f32 {
    atlas.block_emission(tile_pixel(node))
}
fn quad_pixel(size: [u32; 2], uv: &[u32]) -> [u32; 2] {
    std::array::from_fn(|axis| {
        let mean = (0..4)
            .map(|i| f32::from_bits(uv[2 * i + axis]))
            .sum::<f32>()
            * 0.25;
        (mean * size[axis] as f32) as u32
    })
}

impl Mesh {
    fn lights(&self, atlas: Option<&voxel_material::Atlas>) -> Vec<LightQuad> {
        let n = self.positions.len();
        let (records, rules) = self.words[1 + n..].split_at(8 * n);
        self.positions
            .iter()
            .enumerate()
            .filter_map(|(i, &quad)| {
                let mut gain = self.emission.get(i).copied().unwrap_or(0.);
                if self.words[1 + i] & (TILED | OVERLAY) == TILED | OVERLAY {
                    let header = records[8 * i] as usize;
                    let top = rules[header + 1] >> 24;
                    if top != 0 {
                        gain = gain.max(((top - 1) as f32 / 15.).powi(2));
                    }
                }
                if let Some(atlas) = atlas {
                    let uv = &records[8 * i..8 * i + 8];
                    let flags = self.words[1 + i];
                    let emitted = if flags & TILED == 0 {
                        atlas.block_emission(quad_pixel(atlas.block_size(), uv))
                    } else {
                        let node = &rules[uv[0] as usize..];
                        if flags & OVERLAY != 0 {
                            tile_emission(atlas, &node[2..])
                                .max(tile_emission(atlas, &node[node[0] as usize..]))
                        } else {
                            tile_emission(atlas, node)
                        }
                    };
                    gain = gain.max(emitted);
                }
                let flags = self.words[1 + i];
                let mut light = light_quad(i, quad, gain, flags)?;
                // 矩形 U 轴高位承载外侧玻璃中心 (x14,y14,valid)，灯树保留第 25 位给单面标志。
                if flags & TILED != 0 {
                    let medium = records[8 * i + 3] >> 2;
                    light.user_data |= (medium & 0x1ff_ffff) | ((medium >> 25) << 26);
                }
                Some(light)
            })
            .collect()
    }
    // 一个命中记录内保留原图元顺序，压紧属性列。固定矩形在下一步完全展开规则。
    fn select(&self, faces: &[FaceRun]) -> Self {
        let n = self.positions.len();
        let (records, rules) = self.words[1 + n..].split_at(8 * n);
        let count = faces.iter().map(|run| run.range.len()).sum();
        // 固定矩形临时借用原地址布局。当整个表小于每面一个字时，整段复制比逐面重定位便宜。
        let copy_rules = faces[0].key.fixed_rectangle() && rules.len() <= count;
        let mut positions = Vec::with_capacity(count);
        let mut words =
            Vec::with_capacity(1 + 9 * count + if copy_rules { rules.len() } else { 0 });
        let mut indices = Vec::new();
        let mut emission = Vec::new();
        words.push(count as u32);
        for run in faces {
            let (start, end) = (run.range.start, run.range.end);
            positions.extend_from_slice(&self.positions[start..end]);
            words.extend_from_slice(&self.words[1 + start..1 + end]);
            if !self.indices.is_empty() {
                indices.extend_from_slice(&self.indices[2 * start..2 * end]);
            }
            if !self.emission.is_empty() {
                emission.extend_from_slice(&self.emission[start..end]);
            }
        }
        if copy_rules {
            for face in faces {
                words.extend_from_slice(&records[8 * face.range.start..8 * face.range.end]);
            }
            words.extend_from_slice(rules);
            return Self {
                emission,
                positions,
                words,
                indices,
            };
        }
        let mut table = Vec::new();
        let mut last = None;
        for face in faces {
            let span = &records[8 * face.range.start..8 * face.range.end];
            if face.rule_len == 0 {
                words.extend_from_slice(span);
                continue;
            }
            for uv in span.chunks_exact(8) {
                let address = uv[0] as usize;
                let local = match last {
                    Some((previous, local)) if previous == address => local,
                    _ => {
                        let local = table.len() as u32;
                        table.extend_from_slice(&rules[address..address + face.rule_len]);
                        last = Some((address, local));
                        local
                    }
                };
                words.push(local);
                words.extend_from_slice(&uv[1..]);
            }
        }
        words.extend(table);
        Self {
            emission,
            positions,
            words,
            indices,
        }
    }

    // 首字最高位标识固定矩形布局。低两字节的 alpha 界供整段 any-hit 使用。
    fn pack_fixed_rectangles(
        &self,
        mode: Layout,
        direct_atlas: Option<&voxel_material::Atlas>,
        prefix_words: usize,
    ) -> (Vec<u32>, u32) {
        let n = self.positions.len();
        let flags = &self.words[1..=n];
        let (uvs, rules) = self.words[1 + n..].split_at(8 * n);
        let attributes = if mode == Layout::PathTraced {
            PT_ATTRIBUTE_WORDS
        } else {
            0
        };
        let mut packed = Vec::with_capacity(
            prefix_words + 1 + n * (6 + attributes + 2 * usize::from(direct_atlas.is_some())),
        );
        packed.resize(prefix_words, 0);
        packed.push(n as u32 | 0x80000000);
        let mut lowest_alpha = 255;
        let mut lowest_inverse_max = 255;
        for (&flags, uv) in flags.iter().zip(uvs.chunks_exact(8)) {
            let rule = &rules[uv[0] as usize..];
            lowest_alpha = lowest_alpha.min((rule[1] >> 8) & 255);
            lowest_inverse_max = lowest_inverse_max.min((rule[1] >> 16) & 255);
            packed.extend([flags, rule[1], uv[1], uv[2], rule[2], rule[3]]);
        }
        if mode == Layout::PathTraced {
            append_pt_attributes(&mut packed, &self.positions, &self.emission);
        }
        if let Some(atlas) = direct_atlas {
            for uv in uvs.chunks_exact(8) {
                let rule = &rules[uv[0] as usize..];
                packed.extend(atlas.direct_plane(rule[2], rule[3]));
            }
        }
        (packed, lowest_alpha | (lowest_inverse_max << 8))
    }

    fn prepare(
        mut self,
        mode: Layout,
        has_micromaps: bool,
        hardware_cull: bool,
        group: &[FaceRun],
        atlas: Option<&voxel_material::Atlas>,
        prefix_words: usize,
    ) -> Result<PackedGroup> {
        let face = &group[0];
        let n = self.positions.len();
        let lights = if mode == Layout::PathTraced && face.key.may_emit() {
            self.lights(atlas.filter(|_| face.key.may_emit_from_preset()))
        } else {
            Vec::new()
        };
        let flags = &self.words[1..=n];
        let mut coverage = uniform_coverage(flags);
        // 第 23 位通知 any-hit 遮罩或背面可能实际命中介质。普通叶片直接按 alpha 裁切。
        if atlas.is_none() || group.iter().any(|f| f.dielectric && f.mixed) {
            coverage |= 1 << 23;
        }
        let opaque = mode.opaque_quads(flags);
        if has_micromaps {
            static_opacity_indices(mode, flags, hardware_cull, &mut self.indices);
        }
        let words = if face.key.fixed_rectangle() {
            let direct_atlas =
                atlas.filter(|_| mode == Layout::PathTraced && face.key.direct_mers());
            let (words, bounds) = self.pack_fixed_rectangles(mode, direct_atlas, prefix_words);
            coverage |= bounds;
            words
        } else {
            mode.quad_attributes_prefixed(
                &self.positions,
                self.words,
                &self.emission,
                prefix_words,
            )?
        };
        Ok(PackedGroup {
            positions: self.positions,
            words,
            lights,
            indices: self.indices,
            opaque,
            coverage,
        })
    }
}

// 高字节保留覆盖标志，下一字节标记段内会变化的位。低两字节留给整段 alpha 界。
fn uniform_coverage(flags: &[u32]) -> u32 {
    let mask = CUTOUT | TRANSLUCENT | SINGLE_SIDED;
    let first = flags[0] & mask;
    let varying = flags.iter().fold(0, |bits, &f| bits | ((f & mask) ^ first));
    first | (varying >> 8)
}

struct PackedGroup {
    positions: Vec<Quad>,
    words: Vec<u32>,
    lights: Vec<LightQuad>,
    indices: Vec<u32>,
    opaque: bool,
    coverage: u32,
}

const SINGLE_HEADER: usize = 8;

// 每个虚拟 section 一个 TLAS 实例，材质由 BLAS 的 GeometryIndex 在 SBT 中选取。
// 远端灯光持有整组 quad 号，直接映射回该段的局部属性与 UV 规则。
fn pack_groups(
    hardware_cull: bool,
    mut groups: Vec<(u32, PackedGroup)>,
    buffers: (Vec<Quad>, Vec<u32>),
    pool: Option<&rayon::ThreadPool>,
) -> Result<PreparedSection> {
    let first = groups[0].0;
    if groups.len() == 1 {
        let (_, mut group) = groups.pop().unwrap();
        let n = u32::try_from(group.positions.len())?;
        group.words[..SINGLE_HEADER].copy_from_slice(&[
            u32::MAX,
            0,
            0,
            0,
            SINGLE_HEADER as u32,
            0,
            group.coverage,
            n,
        ]);
        return Ok(PreparedSection {
            #[cfg(feature = "upload-bench")]
            material_times: Default::default(),
            positions: group.positions,
            words: group.words,
            ranges: vec![(n, group.opaque, group.indices)],
            first,
            hardware_cull,
            lights: group.lights,
        });
    }
    let span = (groups.last().unwrap().0 - first + 1) as usize;
    let mut ranges: Vec<_> = (0..span).map(|_| (0, false, Vec::new())).collect();
    let count = groups.iter().map(|(_, g)| g.positions.len()).sum::<usize>();
    let n_lights = groups.iter().map(|(_, g)| g.lights.len()).sum();
    let mut lights = Vec::with_capacity(n_lights);
    let map = 4 + 4 * span;
    let header_words = map + count;
    let word_count = header_words + groups.iter().map(|(_, g)| g.words.len()).sum::<usize>();
    u32::try_from(count)?;
    u32::try_from(word_count)?;
    let (mut positions, mut words) = buffers;
    // 多段已各自持有编码结果。原始位置列恰好能容纳重排后的面，无需再分配一份。
    let mut copy_positions = || {
        positions.clear();
        for (_, group) in &groups {
            positions.extend_from_slice(&group.positions);
        }
    };
    let copy_words = || {
        if words.capacity() < word_count {
            words = Vec::with_capacity(word_count);
        } else {
            words.clear();
        }
        words.resize(header_words, 0);
        words[0] = u32::MAX;
        words[1] = map as u32;
        let mut base = 0;
        for (record, g) in &groups {
            let slot = (record - first) as usize;
            let n = g.positions.len();
            let descriptor = [words.len() as u32, base as u32, g.coverage, n as u32];
            words[4 + 4 * slot..8 + 4 * slot].copy_from_slice(&descriptor);
            words[map + base..map + base + n].fill(slot as u32);
            words.extend_from_slice(&g.words);
            base += n;
        }
        words
    };
    let words = if let Some(pool) = pool.filter(|_| count >= 4096) {
        pool.install(|| rayon::join(copy_positions, copy_words)).1
    } else {
        copy_positions();
        copy_words()
    };
    let mut base = 0u32;
    for (record, g) in groups {
        let slot = (record - first) as usize;
        let n = g.positions.len() as u32;
        ranges[slot] = (n, g.opaque, g.indices);
        for light in &g.lights {
            let mut light = *light;
            light.quad = light.quad.checked_add(base).ok_or("quad index overflow")?;
            lights.push(light);
        }
        base += n;
    }
    Ok(PreparedSection {
        #[cfg(feature = "upload-bench")]
        material_times: Default::default(),
        positions,
        words,
        ranges,
        first,
        hardware_cull,
        lights,
    })
}

/// 使用指定材质目录和可选工作池准备并上传一个区块。空几何不占用 BLAS。
pub fn build_static_section(
    mode: Layout,
    gpu: &mut RayDispatch,
    keys: &[DecodeKey],
    atlas: Option<&voxel_material::Atlas>,
    positions: Vec<Quad>,
    attributes: Vec<u32>,
    indices: Vec<u32>,
    emission: Vec<f32>,
    pool: Option<&rayon::ThreadPool>,
) -> Result<Option<RayGeometry>> {
    let materials = SectionMaterials {
        mode,
        keys,
        atlas,
        mapped: gpu.micromap_limits().is_some(),
    };
    materials
        .prepare(positions, attributes, indices, emission, pool)?
        .map(|p| p.upload(gpu))
        .transpose()
}

/// 同一资源代内可被多个 CPU 区块任务共享的只读解码目录。
#[derive(Clone, Copy)]
pub struct SectionMaterials<'a> {
    pub mode: Layout,
    pub keys: &'a [DecodeKey],
    pub atlas: Option<&'a voxel_material::Atlas>,
    pub mapped: bool,
}

/// 工作帧独占的 CPU 材质目录。GPU 地址及绘制状态仍属于渲染器。
pub struct FrameMaterials {
    pub mode: Layout,
    pub keys: Vec<DecodeKey>,
    pub atlas: Option<voxel_material::Atlas>,
    pub mapped: bool,
}

impl FrameMaterials {
    /// 在同一批次的并行计算中借用已冻结的材质与 SBT 顺序。
    pub fn view(&self) -> SectionMaterials<'_> {
        SectionMaterials {
            mode: self.mode,
            keys: &self.keys,
            atlas: self.atlas.as_ref(),
            mapped: self.mapped,
        }
    }
}

/// 已完成 CPU 材质分组的单区块。仅由持有对应 Vulkan 资源代的调用者提交。
pub struct PreparedSection {
    /// 材质解码、分桶、各段编码和 BLAS 属性拼装的墙钟时间，供区块基准采样。
    #[cfg(feature = "upload-bench")]
    pub material_times: [std::time::Duration; 4],
    positions: Vec<Quad>,
    words: Vec<u32>,
    ranges: Vec<(u32, bool, Vec<u32>)>,
    first: u32,
    hardware_cull: bool,
    lights: Vec<LightQuad>,
}
impl PreparedSection {
    /// 独占一段纯色 PT 几何，要求第零个 SBT 槽为 DecodeKey::COLOR。
    /// 每面一个 0xRRGGBB，可选叠加 COLOR_GLASS 或 COLOR_WATER。空发光列表示全暗。
    /// 不生成 UV 或规则表。无面返回 None，输入错误时不触碰设备。
    pub fn colors(positions: Vec<Quad>, colors: &[u32], emission: &[f32]) -> Result<Option<Self>> {
        let n = positions.len();
        if n != colors.len()
            || n > (u32::MAX as usize - SINGLE_HEADER - 1) / (1 + PT_ATTRIBUTE_WORDS)
            || colors
                .iter()
                .any(|&c| !matches!(c & 0xff000000, 0 | crate::COLOR_GLASS | crate::COLOR_WATER))
            || !emission.is_empty()
                && (emission.len() != n || emission.iter().any(|&v| !v.is_finite() || v < 0.))
        {
            return Err("invalid flat color section".into());
        }
        if n == 0 {
            return Ok(None);
        }
        let mut words = Vec::with_capacity(SINGLE_HEADER + 1 + (1 + PT_ATTRIBUTE_WORDS) * n);
        words.resize(SINGLE_HEADER, 0);
        // 两个高位同时为 1，区别于固定矩形和动态特征面。远端灯光也按此头解码。
        words.push(0xc0000000 | n as u32);
        words.extend_from_slice(colors);
        append_pt_attributes(&mut words, &positions, emission);
        let group = PackedGroup {
            lights: quad_lights(&positions, emission, colors),
            positions,
            words,
            indices: Vec::new(),
            opaque: true,
            coverage: uniform_coverage(colors),
        };
        pack_groups(false, vec![(0, group)], (Vec::new(), Vec::new()), None).map(Some)
    }

    /// 面数、非空材质段数和最终着色属性字节数，用于验证前后负载。
    #[cfg(feature = "upload-bench")]
    pub fn bench_counts(&self) -> [u64; 3] {
        [
            self.positions.len() as u64,
            self.ranges.iter().filter(|r| r.0 != 0).count() as u64,
            self.words.len() as u64 * 4,
        ]
    }

    /// 在拥有同代设备的渲染线程录制该区块的 BLAS 和光源。
    pub fn upload(self, gpu: &mut RayDispatch) -> Result<RayGeometry> {
        let Self {
            positions,
            words,
            ranges,
            first,
            hardware_cull,
            lights,
            ..
        } = self;
        let ranges: Vec<_> = ranges
            .iter()
            .map(|(count, opaque, indices)| laser_vulkan::QuadGroup {
                count: *count,
                opaque: *opaque,
                opacity_indices: indices,
            })
            .collect();
        let id = gpu.build_quad_groups(
            &positions,
            bytemuck::cast_slice(&words),
            &ranges,
            first,
            hardware_cull,
        )?;
        if !lights.is_empty()
            && let Err(e) = gpu.set_geometry_lights(id, &lights)
        {
            gpu.release_geometry(id)?;
            return Err(e.into());
        }
        Ok(id)
    }
}
impl SectionMaterials<'_> {
    /// 构造一个独立 BLAS 的 CPU 输入。嵌套并行复用调用者的工作池。
    pub fn prepare(
        self,
        positions: Vec<Quad>,
        mut attributes: Vec<u32>,
        mut indices: Vec<u32>,
        emission: Vec<f32>,
        pool: Option<&rayon::ThreadPool>,
    ) -> Result<Option<PreparedSection>> {
        let Self {
            mode,
            keys,
            atlas,
            mapped,
        } = self;
        let n = positions.len();
        if !emission.is_empty()
            && (emission.len() != n || emission.iter().any(|l| !l.is_finite() || *l < 0.))
        {
            return Err("invalid quad emission".into());
        }
        if !indices.is_empty() && indices.len() != 2 * n {
            return Err("invalid static quad opacity indices".into());
        }
        #[cfg(feature = "upload-bench")]
        let start = std::time::Instant::now();
        let optical = atlas.filter(|_| mode == Layout::PathTraced);
        const FACE_BLOCK: usize = 1024;
        let blocks = if let Some(pool) = pool.filter(|_| n > FACE_BLOCK) {
            use rayon::prelude::*;
            if attributes.first() != Some(&u32::try_from(n)?) || attributes.len() < 1 + 9 * n {
                return Err("invalid static quad columns".into());
            }
            let (flags, data) = attributes[1..].split_at(n);
            let (records, rules) = data.split_at(8 * n);
            pool.install(|| {
                flags
                    .par_chunks(FACE_BLOCK)
                    .enumerate()
                    .map(|(block, flags)| {
                        let start = block * FACE_BLOCK;
                        let mut faces = Vec::new();
                        decode_faces(
                            start,
                            flags,
                            &records[8 * start..8 * (start + flags.len())],
                            rules,
                            mapped,
                            optical,
                            &emission,
                            |face| faces.push(face),
                        )?;
                        Ok(faces)
                    })
                    .collect::<Result<Vec<_>>>()
            })?
        } else {
            let mut faces = Vec::new();
            visit_faces(n, &attributes, mapped, optical, &emission, |face| {
                faces.push(face)
            })?;
            vec![faces]
        };
        if n == 0 {
            return Ok(None);
        }
        #[cfg(feature = "upload-bench")]
        let decoded = std::time::Instant::now();
        // SBT 槽位已经给定全序。按槽追加一次，同时保留各段内部的原始面顺序。
        let mut buckets: Vec<Vec<FaceRun>> = (0..keys.len()).map(|_| Vec::new()).collect();
        let mut last = None;
        let mut hardware_cull = true;
        for mut face in blocks.into_iter().flatten() {
            let key = face.key;
            let slot = match last {
                Some((k, slot)) if k == key => slot,
                _ => {
                    let slot = keys
                        .binary_search(&key)
                        .or_else(|_| keys.binary_search(&key.generic()))
                        .map_err(|_| format!("unregistered terrain decode key {key:?}"))?;
                    last = Some((key, slot));
                    slot
                }
            };
            face.key = keys[slot];
            if mode == Layout::PathTraced && face.dielectric {
                face.single = false;
                for index in face.range.clone() {
                    let flags = &mut attributes[1 + index];
                    let maps = indices.get_mut(2 * index..2 * index + 2);
                    if face.mixed {
                        // 已烘焙的 alpha 微图可能剔除透明玻璃，混合面必须按可见纹素判定。
                        if let Some(maps) = maps {
                            if maps.iter().any(|&v| v != opacity::OPAQUE) {
                                *flags |= CUTOUT;
                            }
                            maps.fill(opacity::UNKNOWN);
                        }
                    } else {
                        // 只有显式单面透明界面可裁背。仅由纹素识别出的介质仍需双面出射。
                        if *flags & TRANSLUCENT == 0 {
                            *flags &= !SINGLE_SIDED;
                        }
                        *flags = (*flags & !CUTOUT) | TRANSLUCENT;
                        if let Some(maps) = maps {
                            maps.fill(opacity::OPAQUE);
                        }
                    }
                }
            }
            hardware_cull &= face.single;
            buckets[slot].push(face);
        }
        let mesh = Mesh {
            emission,
            positions,
            words: attributes,
            indices,
        };
        let mut active: Vec<_> = buckets
            .into_iter()
            .enumerate()
            .filter(|(_, g)| !g.is_empty())
            .collect();
        #[cfg(feature = "upload-bench")]
        let routed = std::time::Instant::now();
        let (groups, buffers) = if active.len() == 1 {
            let (slot, group) = active.pop().unwrap();
            (
                vec![(
                    u32::try_from(slot)?,
                    mesh.prepare(mode, mapped, hardware_cull, &group, atlas, SINGLE_HEADER)?,
                )],
                (Vec::new(), Vec::new()),
            )
        } else {
            let prepare = |(slot, group): (usize, Vec<FaceRun>)| -> Result<_> {
                Ok((
                    u32::try_from(slot)?,
                    mesh.select(&group)
                        .prepare(mode, mapped, hardware_cull, &group, atlas, 0)?,
                ))
            };
            let groups = if let Some(pool) = pool {
                use rayon::prelude::*;
                pool.install(|| {
                    active
                        .into_par_iter()
                        .map(prepare)
                        .collect::<Result<Vec<_>>>()
                })?
            } else {
                active
                    .into_iter()
                    .map(prepare)
                    .collect::<Result<Vec<_>>>()?
            };
            (groups, (mesh.positions, mesh.words))
        };
        #[cfg(feature = "upload-bench")]
        let encoded = std::time::Instant::now();
        let prepared = pack_groups(hardware_cull, groups, buffers, pool)?;
        #[cfg(feature = "upload-bench")]
        let prepared = PreparedSection {
            material_times: [
                decoded - start,
                routed - decoded,
                encoded - routed,
                encoded.elapsed(),
            ],
            ..prepared
        };
        Ok(Some(prepared))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UvRule;

    #[test]
    fn color_header_and_lights_are_addressable_without_uv() {
        let quad = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        let flags = [crate::COLOR_WATER, 0xffecaa];
        let section = PreparedSection::colors(vec![quad; 2], &flags, &[0., 2.])
            .unwrap()
            .unwrap();
        assert_eq!(
            section.words.len(),
            SINGLE_HEADER + 1 + 2 * (1 + PT_ATTRIBUTE_WORDS)
        );
        assert_eq!(
            &section.words[SINGLE_HEADER..SINGLE_HEADER + 3],
            &[0xc0000002, flags[0], flags[1]]
        );
        assert_eq!(section.ranges, [(2, true, Vec::new())]);
        assert_eq!(section.lights.len(), 1);
        assert_eq!(section.lights[0].quad, 1);
        assert_eq!(section.words.last(), Some(&2f32.to_bits()));
        assert!(PreparedSection::colors(vec![quad], &[TILED], &[]).is_err());
        assert!(PreparedSection::colors(vec![quad], &[], &[]).is_err());
        assert!(
            PreparedSection::colors(Vec::new(), &[], &[])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn grouped_buffers_keep_sparse_descriptors_and_global_light_indices() {
        let a = [[1.; 3]; 4];
        let b = [[2.; 3]; 4];
        let group = |point, words, n, coverage| PackedGroup {
            positions: vec![point; n],
            words,
            indices: vec![coverage; 2 * n],
            lights: vec![LightQuad {
                vertices: point,
                quad: 0,
                power: 1.,
                user_data: 0,
            }],
            opaque: true,
            coverage,
        };
        let groups = vec![
            (4, group(a, vec![50, 51, 52], 2, 7)),
            (6, group(b, vec![53], 1, 8)),
        ];
        let result = pack_groups(false, groups, (vec![b; 3], vec![99; 64]), None).unwrap();
        assert_eq!(result.first, 4);
        assert_eq!(result.positions, [a, a, b]);
        assert_eq!(
            result.ranges,
            [
                (2, true, vec![7; 4]),
                (0, false, vec![]),
                (1, true, vec![8; 2])
            ]
        );
        assert_eq!(
            result.words,
            [
                u32::MAX,
                16,
                0,
                0,
                19,
                0,
                7,
                2,
                0,
                0,
                0,
                0,
                22,
                2,
                8,
                1,
                0,
                0,
                2,
                50,
                51,
                52,
                53
            ]
        );
        assert_eq!([result.lights[0].quad, result.lights[1].quad], [0, 2]);
    }

    #[test]
    fn coverage_summary_only_substitutes_flags_that_agree_for_this_facing() {
        let flags = [CUTOUT | SINGLE_SIDED | 0x112233, CUTOUT | 0x445566];
        let summary = uniform_coverage(&flags);
        let front = CUTOUT | TRANSLUCENT;
        assert_eq!((summary << 8) & front, 0);
        assert_eq!(summary & front, CUTOUT);
        assert_ne!((summary << 8) & (front | SINGLE_SIDED), 0);
        let mixed = uniform_coverage(&[CUTOUT, TRANSLUCENT]);
        assert_eq!((mixed << 8) & front, front);
    }
    #[test]
    fn glass_contact_preserves_any_hit_for_backface_culling() {
        use opacity::{OPAQUE, UNKNOWN};
        let flags = [TRANSLUCENT, TRANSLUCENT | SINGLE_SIDED];
        assert!(!Layout::PathTraced.opaque_quads(&flags));
        let mut indices = vec![OPAQUE; 4];
        static_opacity_indices(Layout::PathTraced, &flags, false, &mut indices);
        assert_eq!(indices, [OPAQUE, OPAQUE, UNKNOWN, UNKNOWN]);
    }

    #[test]
    fn static_opacity_preserves_maps_and_only_invokes_any_hit_for_unknown_alpha() {
        use opacity::{OPAQUE, TRANSPARENT, UNKNOWN};
        let mut indices = vec![UNKNOWN, 7, TRANSPARENT, OPAQUE, UNKNOWN, UNKNOWN];
        static_opacity_indices(
            Layout::Layered,
            &[SINGLE_SIDED, SINGLE_SIDED, SINGLE_SIDED | TRANSLUCENT],
            true,
            &mut indices,
        );
        assert_eq!(indices, [OPAQUE, 7, TRANSPARENT, OPAQUE, UNKNOWN, UNKNOWN]);
        indices.clear();
        assert!(Layout::PathTraced.opaque_quads(&[TRANSLUCENT]));
        assert!(!Layout::Layered.opaque_quads(&[TRANSLUCENT]));
        static_opacity_indices(
            Layout::PathTraced,
            &[TRANSLUCENT, CUTOUT],
            false,
            &mut indices,
        );
        assert_eq!(indices, [OPAQUE, OPAQUE, UNKNOWN, UNKNOWN]);
        indices[0] = UNKNOWN;
        static_opacity_indices(
            Layout::PathTraced,
            &[TRANSLUCENT, CUTOUT],
            false,
            &mut indices,
        );
        assert_eq!(indices, [OPAQUE, OPAQUE, UNKNOWN, UNKNOWN]);
    }

    #[test]
    fn mixed_sided_section_keeps_opaque_candidates_for_facing() {
        use opacity::{OPAQUE, TRANSPARENT, UNKNOWN};
        let mut indices = vec![OPAQUE, UNKNOWN, TRANSPARENT, 7, UNKNOWN, OPAQUE];
        static_opacity_indices(
            Layout::PathTraced,
            &[SINGLE_SIDED, SINGLE_SIDED | CUTOUT, 0],
            false,
            &mut indices,
        );
        assert_eq!(indices, [UNKNOWN, UNKNOWN, TRANSPARENT, 7, OPAQUE, OPAQUE]);
    }

    #[test]
    fn emissive_overlay_registers_both_triangles_of_an_unlit_base() {
        // 规则表含一个顶层和一个底层固定矩形，贴层最大亮度覆盖整个 quad 的采样域。
        let attributes = vec![
            1,
            TILED | OVERLAY,
            0,
            1,
            1,
            0,
            1,
            0,
            0,
            0,
            6,
            16 << 24,
            0,
            2,
            0,
            1,
            0,
            2,
            0,
            1,
        ];
        let mesh = Mesh {
            words: attributes,
            positions: vec![[[0., 0., 0.], [2., 0., 0.], [2., 1., 0.], [0., 1., 0.]]],
            indices: Vec::new(),
            emission: Vec::new(),
        };
        let lights = mesh.lights(None);
        assert_eq!(lights.len(), 1);
        assert_eq!((lights[0].quad, lights[0].power), (0, 2.0));
    }

    #[test]
    fn light_medium_keeps_both_texel_coordinates_and_sidedness() {
        let medium = (1 << 28) | (0x3abb << 14) | 0x3745;
        let quad = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        for sided in [0, SINGLE_SIDED] {
            let mesh = Mesh {
                words: vec![
                    1,
                    TILED | sided | 0xffffff,
                    0,
                    1,
                    1,
                    1 | (medium << 2),
                    2,
                    0,
                    0,
                    0,
                ],
                positions: vec![quad],
                indices: vec![],
                emission: vec![1.],
            };
            let data = mesh.lights(None)[0].user_data;
            assert_eq!(data & SINGLE_SIDED, sided);
            assert_eq!((data & 0x1ff_ffff) | ((data >> 26) << 25), medium);
            assert_eq!(
                quad_lights(&[quad], &[1.], &[sided | 0xf0ff_ffff])[0].user_data,
                sided
            );
        }
    }

    #[test]
    fn fixed_group_packs_identical_words_with_shared_and_relocated_rules() {
        let key = DecodeKey::tiled(UvRule::RECTANGLE, None);
        let mut words = vec![24];
        words.extend([TILED; 24]);
        for i in 0..24 {
            words.extend([(i % 2) * 4, i + 1, i + 2, 0, 1, 0, 0, 0]);
        }
        words.extend([0, 2, 3, 4, 0, 258, 11, 12]);
        let mut mesh = Mesh {
            emission: (0..24).map(|i| i as f32 / 24.).collect(),
            positions: (0..24).map(|i| [[i as f32; 3]; 4]).collect(),
            indices: Vec::new(),
            words,
        };
        let faces: Vec<_> = [3..10, 16..24]
            .map(|range| FaceRun {
                range,
                key,
                single: false,
                dielectric: false,
                mixed: false,
                rule_len: 4,
            })
            .into();
        let shared = mesh.select(&faces);
        mesh.words.extend([0; 32]);
        let relocated = mesh.select(&faces);
        assert_ne!(shared.words, relocated.words);
        for mode in [Layout::PathTraced, Layout::Layered] {
            assert_eq!(
                shared.pack_fixed_rectangles(mode, None, 0),
                relocated.pack_fixed_rectangles(mode, None, 0)
            );
        }
    }

    #[test]
    fn split_preserves_winding_micromaps_and_relocates_only_used_rules() {
        let flags = [TILED, 0, TILED | SINGLE_SIDED, TILED | SINGLE_SIDED];
        let offsets = [0, 0, 4, 0];
        let mut words = vec![4];
        words.extend(flags);
        for address in offsets {
            words.extend([address, 1, 1, 0, 1, 10, 11, 12]);
        }
        words.extend([0, 2, 0, 4, 0, 2, 10, 20]);
        let mesh = Mesh {
            emission: vec![0., 0., 0.25, 1.],
            positions: (0..4).map(|i| [[i as f32; 3]; 4]).collect(),
            indices: (0..8).collect(),
            words,
        };
        let key = DecodeKey::tiled(UvRule::RECTANGLE, None);
        assert_eq!(
            static_decode_keys(4, &mesh.words).unwrap(),
            [DecodeKey::BLOCK, key]
        );
        let mut selected = Vec::new();
        visit_faces(4, &mesh.words, true, None, &[], |face| {
            if face.single {
                selected.push(face);
            }
        })
        .unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].range, 2..4);
        let single = mesh.select(&selected);
        assert_eq!(single.positions, mesh.positions[2..4]);
        assert_eq!(single.indices, [4, 5, 6, 7]);
        assert_eq!(single.emission, [0.25, 1.]);
        assert_eq!(
            single.words,
            [
                2,
                TILED | SINGLE_SIDED,
                TILED | SINGLE_SIDED,
                0,
                1,
                1,
                0,
                1,
                10,
                11,
                12,
                4,
                1,
                1,
                0,
                1,
                10,
                11,
                12,
                0,
                2,
                10,
                20,
                0,
                2,
                0,
                4
            ]
        );
    }
    #[test]
    fn tiled_and_plain_quads_share_position_column_before_relative_rules() {
        let points = [[[1.0f32; 3]; 4], [[2.0; 3]; 4]];
        let mut attributes = vec![0; 19];
        attributes[..3].copy_from_slice(&[2, 1 << 26, 0x00ffffff]);
        attributes[3] = 1; // 第一个矩形使用规则表中偏移为 1 的规则。
        attributes.extend([6, 7]);
        let packed = Layout::PathTraced
            .quad_attributes(&points, attributes.clone(), &[0., 0.5])
            .unwrap();
        assert_eq!(&packed[..19], &attributes[..19]);
        assert_eq!(&packed[19..31], bytemuck::cast_slice::<_, u32>(&points[0]));
        assert_eq!(&packed[32..44], bytemuck::cast_slice::<_, u32>(&points[1]));
        assert_eq!(&packed[44..], &[0.5f32.to_bits(), 6, 7]);
        assert_eq!(
            Layout::Layered
                .quad_attributes(&points, attributes.clone(), &[0., 0.5])
                .unwrap(),
            attributes
        );
    }
}
