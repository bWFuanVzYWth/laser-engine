//! 局部发光面树由 BLAS 所有者持有；世界树只借用已发布实例的子树设备地址。
use crate::{
    Error, Result,
    compute::ComputePipeline,
    gpu::{Buffer, Gpu},
};
use ash::vk;
use bytemuck::{Pod, Zeroable};

/// 局部空间四边形，三角形绕序为 012、023。quad 是命中属性中的原始面号。
/// 提案功率为正且有限（通常是面积乘发光亮度）。输入按面号严格递增。
/// 两个三角形的面积之和须为正。几何运算、变换后的质心与总功率须在 f32 范围内。
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LightQuad {
    pub vertices: [[f32; 3]; 4],
    pub quad: u32,
    pub power: f32,
    /// 应用附加的面属性，GPU 选中灯后原样返回。
    pub user_data: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub(crate) struct Header {
    metrics: u64,
    lookup: u64,
    records: u64,
    count: u32,
    leaves_and_lookup: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Placement {
    local: Header,
    rows: [f32; 12],
    instance_and_transform: u32,
    emission: f32,
    area_scale: f32,
    winding: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Build {
    tree: Header,
    source: u64,
    sorted: u64,
    destination: u64,
    upper: u32,
    mode: u32,
    width: u32,
    first: u32,
}

pub(crate) const MAX_LIGHTS: u32 = 1 << 24;
const USAGE: vk::BufferUsageFlags = vk::BufferUsageFlags::from_raw(
    vk::BufferUsageFlags::STORAGE_BUFFER.as_raw()
        | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS.as_raw(),
);
pub(crate) struct Tree {
    pub(crate) header: Header,
    _storage: Buffer,
}
pub(crate) struct Builder(ComputePipeline);
impl Builder {
    pub(crate) fn new(gpu: &Gpu) -> Result<Self> {
        Ok(Self(ComputePipeline::new(
            gpu,
            include_bytes!(concat!(env!("OUT_DIR"), "/light_build.spv")),
            c"build_lights",
            size_of::<Build>() as u32,
        )?))
    }
    pub(crate) fn local(&self, gpu: &mut Gpu, quads: &[LightQuad]) -> Result<Option<Tree>> {
        if quads.is_empty() {
            return Ok(None);
        }
        if quads.windows(2).any(|w| w[0].quad >= w[1].quad)
            || quads.iter().any(|q| {
                !q.power.is_finite()
                    || q.power <= 0.
                    || q.vertices.iter().flatten().any(|p| !p.is_finite())
            })
        {
            return Err(Error::InvalidInput("invalid light quads"));
        }
        self.build(
            gpu,
            bytemuck::cast_slice(quads),
            quads.len(),
            false,
            quads.len() as u32,
            [quads[0].quad, quads[quads.len() - 1].quad],
        )
        .map(Some)
    }
    fn build(
        &self,
        gpu: &mut Gpu,
        records: &[u8],
        count: usize,
        upper: bool,
        leaves: u32,
        ids: [u32; 2],
    ) -> Result<Tree> {
        if count > MAX_LIGHTS as usize {
            return Err(Error::InvalidInput("light selector capacity exceeded"));
        }
        let count = count as u32;
        let source = gpu.scene_upload(records, USAGE)?;
        let n = u64::from(count);
        let lookup = 32 * n;
        let span = u64::from(ids[1]) - u64::from(ids[0]) + 1;
        let direct = span <= 2 * n;
        let lookup_kind = if !direct {
            0
        } else if ids[0] == 0 && span == n {
            2
        } else {
            1
        };
        let lookup_bytes = match lookup_kind {
            2 => 4 * n,
            1 => 8 + 4 * span,
            _ => 8 * n,
        };
        let payload = (lookup + lookup_bytes).next_multiple_of(64);
        let payload_bytes = if upper { records.len() as u64 } else { 64 * n };
        let storage = gpu.scene_buffer(
            63 + payload + payload_bytes,
            USAGE | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        // 查询端按 16 B 向量读取，64 B 对齐使四个顶点同处一个连续的记录。
        let base = storage.address().next_multiple_of(64);
        let lookup_offset = base - storage.address() + lookup;
        let header = Header {
            metrics: base,
            lookup: base + lookup,
            records: base + payload,
            count,
            leaves_and_lookup: leaves | (lookup_kind << 30),
        };
        let scratch = if count > 1 {
            Some(gpu.scene_buffer(32 * u64::from(count), USAGE)?)
        } else {
            None
        };
        let mut input = scratch.as_ref().map_or(0, Buffer::address);
        let mut output = input + 16 * u64::from(count);
        gpu.record(|_, cmd| unsafe {
            let kernel = &self.0;
            let device = &kernel.device;
            if lookup_kind == 1 {
                let bounds = [ids[0], span as u32];
                device.cmd_update_buffer(
                    cmd,
                    storage.raw,
                    lookup_offset,
                    bytemuck::cast_slice(&bounds),
                );
                if span != n {
                    device.cmd_fill_buffer(cmd, storage.raw, lookup_offset + 8, span * 4, 0);
                }
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::COMPUTE_SHADER
                        | vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(
                            vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                        )],
                    &[],
                    &[],
                );
            }
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, kernel.pipeline);
            let pass = |mode, width, work: u32, sorted, destination| {
                for first in (0..work).step_by(65535 * 64) {
                    let push = Build {
                        tree: header,
                        source: source.address(),
                        sorted,
                        destination,
                        upper: upper.into(),
                        mode,
                        width,
                        first,
                    };
                    device.cmd_push_constants(
                        cmd,
                        kernel.layout,
                        vk::ShaderStageFlags::COMPUTE,
                        0,
                        bytemuck::bytes_of(&push),
                    );
                    device.cmd_dispatch(cmd, (work - first).div_ceil(64).min(65535), 1, 1);
                }
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::COMPUTE_SHADER
                        | vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                        .dst_access_mask(
                            vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                        )],
                    &[],
                    &[],
                );
            };
            if count > 1 {
                pass(0, 0, count, output, input);
                let mut width = 64;
                while width < count {
                    pass(1, width, count, input, output);
                    std::mem::swap(&mut input, &mut output);
                    width *= 2;
                }
            }
            for level in (0..=count.next_power_of_two().ilog2()).rev() {
                pass(2, level, 1 << level, input, output);
            }
        })?;
        gpu.after_frame(move |s| {
            s.put(source);
            if let Some(b) = scratch {
                s.put(b);
            }
        });
        Ok(Tree {
            header,
            _storage: storage,
        })
    }
}

pub(crate) struct World {
    pub(crate) binding: Buffer,
    tree: Tree,
    leaves: u32,
}
impl Tree {
    pub(crate) fn recycle(self, s: &mut crate::submission::Spares) {
        s.put(self._storage);
    }
}

impl World {
    pub(crate) fn recycle(self, s: &mut crate::submission::Spares) {
        s.put(self.binding);
        self.tree.recycle(s);
    }

    pub(crate) fn build(
        gpu: &mut Gpu,
        builder: Option<&Builder>,
        entries: &[Placement],
        prefix: Option<&World>,
    ) -> Result<Option<Self>> {
        if entries.is_empty() {
            return Ok(None);
        }
        let leaves = entries
            .iter()
            .map(|e| u64::from(e.local.count))
            .sum::<u64>();
        if leaves + prefix.map_or(0, |p| u64::from(p.leaves)) > u64::from(MAX_LIGHTS) {
            return Err(Error::InvalidInput(
                "world light selector capacity exceeded",
            ));
        }
        let tree = builder
            .ok_or(Error::InvalidInput("missing light builder"))?
            .build(
                gpu,
                bytemuck::cast_slice(entries),
                entries.len(),
                true,
                leaves as u32,
                [
                    entries[0].instance_and_transform & 0xffffff,
                    entries[entries.len() - 1].instance_and_transform & 0xffffff,
                ],
            )?;
        let headers = prefix.map_or([tree.header, Header::default()], |p| {
            [p.tree.header, tree.header]
        });
        let binding = gpu.scene_upload(
            bytemuck::cast_slice(&headers),
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        Ok(Some(Self {
            binding,
            tree,
            leaves: leaves as u32,
        }))
    }
}
// instance 的低 24 位与 TLAS custom index 一致，高字节描述局部距离的计算方式。
#[repr(u32)]
#[derive(Clone, Copy)]
enum TransformKind {
    Translation,
    Similarity,
    Affine,
}
impl Placement {
    pub(crate) fn new(tree: &Tree, index: usize, rows: [f32; 12], emission: f32) -> Result<Self> {
        let kind = if rows[..3] == [1., 0., 0.]
            && rows[4..7] == [0., 1., 0.]
            && rows[8..11] == [0., 0., 1.]
        {
            TransformKind::Translation
        } else {
            TransformKind::Affine
        };
        Self::with_transform(tree, index, rows, emission, kind)
    }
    fn with_transform(
        tree: &Tree,
        index: usize,
        rows: [f32; 12],
        emission: f32,
        kind: TransformKind,
    ) -> Result<Self> {
        // 相似变换的面积缩放是 s²。非均匀仿射时仅用此平均近似分配 proposal，
        // 真正的面积 PDF 由返回的四个世界空间顶点决定。
        let area_scale = rows
            .chunks_exact(4)
            .map(|r| r[..3].iter().map(|x| x * x).sum::<f32>())
            .sum::<f32>()
            / 3.;
        if !rows.iter().all(|v| v.is_finite())
            || !area_scale.is_finite()
            || area_scale <= 0.
            || !emission.is_finite()
            || emission <= 0.
        {
            return Err(Error::InvalidInput("invalid emissive transform"));
        }
        Ok(Self {
            local: tree.header,
            rows,
            instance_and_transform: index as u32 | (kind as u32) << 24,
            emission,
            area_scale,
            winding: (rows[0] * (rows[5] * rows[10] - rows[6] * rows[9])
                + rows[1] * (rows[6] * rows[8] - rows[4] * rows[10])
                + rows[2] * (rows[4] * rows[9] - rows[5] * rows[8]))
                .signum(),
        })
    }
}
impl Placement {
    pub(crate) fn translated(
        tree: &Tree,
        index: usize,
        [x, y, z]: [f32; 3],
        emission: f32,
    ) -> Result<Self> {
        Self::new(
            tree,
            index,
            [1., 0., 0., x, 0., 1., 0., y, 0., 0., 1., z],
            emission,
        )
    }
}

pub(crate) fn dynamic(
    catalog: Option<&crate::raytracing::TemplateCatalog>,
    extra: Option<&crate::raytracing::QuadTemplate>,
    transforms: crate::InstanceTransforms,
    emission: &[f32],
    base: usize,
) -> Result<Vec<Placement>> {
    if !emission.is_empty()
        && (emission.len() != transforms.len()
            || emission.iter().any(|v| !v.is_finite() || *v < 0.))
    {
        return Err(Error::InvalidInput("invalid dynamic emission multipliers"));
    }
    let mut result = Vec::new();
    let geometries = catalog.map_or(&[][..], |catalog| catalog.geometries.as_slice());
    let mut index = base;
    let mut visit =
        |slot: u32, make: &dyn Fn(&Tree, usize, f32) -> Result<Placement>| -> Result<()> {
            let scale = emission.get(index - base).copied().unwrap_or(1.);
            let geometry = geometries
                .get(slot as usize)
                .or_else(|| {
                    (slot as usize == geometries.len())
                        .then_some(extra)
                        .flatten()
                })
                .ok_or(Error::InvalidInput("invalid dynamic light slot"))?;
            if scale > 0.
                && let Some(tree) = &geometry.lights
            {
                result.push(make(tree, index, scale)?);
            }
            index += 1;
            Ok(())
        };
    for t in transforms.translations {
        visit(t.template, &|tree, i, e| {
            Placement::translated(tree, i, t.offset, e)
        })?;
    }
    for t in transforms.similarities {
        visit(t.template, &|tree, i, e| {
            let [x, y, z, w] = t.rotation;
            let [a, b, c] = t.offset;
            let s = t.scale;
            Placement::with_transform(
                tree,
                i,
                [
                    s * (1. - 2. * (y * y + z * z)),
                    s * 2. * (x * y - z * w),
                    s * 2. * (x * z + y * w),
                    a,
                    s * 2. * (x * y + z * w),
                    s * (1. - 2. * (x * x + z * z)),
                    s * 2. * (y * z - x * w),
                    b,
                    s * 2. * (x * z - y * w),
                    s * 2. * (y * z + x * w),
                    s * (1. - 2. * (x * x + y * y)),
                    c,
                ],
                e,
                TransformKind::Similarity,
            )
        })?;
    }
    for t in transforms.affines {
        visit(t.template, &|tree, i, e| {
            let rows = std::array::from_fn(|j| {
                if j % 4 == 3 {
                    t.offset[j / 4]
                } else {
                    t.basis[(j % 4) * 3 + j / 4]
                }
            });
            Placement::new(tree, i, rows, e)
        })?;
    }
    Ok(result)
}
