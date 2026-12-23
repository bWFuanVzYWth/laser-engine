//! 场景上传、BLAS/TLAS 构建与 RT 管线的着色器绑定表。
#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    Error, RayProgramVariants, Result, TriangleScene,
    gpu::{Buffer, Gpu, align_up},
};
use ash::vk;
use std::io::Cursor;

pub struct AccelerationStructure {
    accel: ash::khr::acceleration_structure::Device,
    pub raw: vk::AccelerationStructureKHR,
    instance_flags: vk::GeometryInstanceFlagsKHR,
    storage: Option<Buffer>,
}

impl AccelerationStructure {
    fn recycle(mut self, spares: &mut crate::submission::Spares) {
        let storage = self.storage.take().unwrap();
        drop(self);
        spares.put(storage);
    }
    /// 取得加速结构的设备地址。
    pub fn address(&self) -> u64 {
        unsafe {
            self.accel.get_acceleration_structure_device_address(
                &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                    .acceleration_structure(self.raw),
            )
        }
    }
}

impl Drop for AccelerationStructure {
    fn drop(&mut self) {
        unsafe {
            self.accel.destroy_acceleration_structure(self.raw, None);
        }
    }
}

fn allocate_acceleration_structure(
    gpu: &mut Gpu,
    ty: vk::AccelerationStructureTypeKHR,
    size: u64,
) -> Result<AccelerationStructure> {
    let storage = gpu.scene_buffer(
        size,
        vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR
            | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
    )?;
    let raw = unsafe {
        gpu.accel.create_acceleration_structure(
            &vk::AccelerationStructureCreateInfoKHR::default()
                .buffer(storage.raw)
                .size(size)
                .ty(ty),
            None,
        )?
    };
    Ok(AccelerationStructure {
        accel: gpu.accel.clone(),
        raw,
        storage: Some(storage),
        instance_flags: vk::GeometryInstanceFlagsKHR::TRIANGLE_FACING_CULL_DISABLE,
    })
}

fn build_acceleration_structure(
    gpu: &mut Gpu,
    ty: vk::AccelerationStructureTypeKHR,
    geometries: &[vk::AccelerationStructureGeometryKHR<'_>],
    counts: &[u32],
    before: impl FnOnce(vk::CommandBuffer),
) -> Result<AccelerationStructure> {
    unsafe {
        let mut build = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(ty)
            .flags(vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .geometries(geometries);
        let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
        gpu.accel.get_acceleration_structure_build_sizes(
            vk::AccelerationStructureBuildTypeKHR::DEVICE,
            &build,
            counts,
            &mut sizes,
        );
        let result = allocate_acceleration_structure(gpu, ty, sizes.acceleration_structure_size)?;
        let scratch = gpu.as_scratch(sizes.build_scratch_size)?;
        build.dst_acceleration_structure = result.raw;
        build.scratch_data = vk::DeviceOrHostAddressKHR {
            device_address: scratch,
        };
        let ranges: Vec<_> = counts
            .iter()
            .map(|&n| vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(n))
            .collect();
        gpu.record(|gpu, cmd| {
            before(cmd);
            gpu.accel
                .cmd_build_acceleration_structures(cmd, &[build], &[&ranges]);
            // BLAS 写入对下一次 TLAS build / TraceRays 可见。
            gpu.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR
                    | vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR)
                    .dst_access_mask(
                        vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR
                            | vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR,
                    )],
                &[],
                &[],
            );
        })?;
        Ok(result)
    }
}

const AABB_QUERY_BINDING: u32 = 36;
const AABB_QUERY_STRIDE: u64 = 24;

/// 独占固定容量的 AABB 查询结构。工作区由调用方的 raygen 或 compute 逐轮填充。
pub(crate) struct AabbQuery {
    tlas: AccelerationStructure,
    blas: AccelerationStructure,
    instance: Buffer,
    scratch: Buffer,
    offset: u64,
    count: u32,
}

impl AabbQuery {
    fn aabbs(address: u64) -> vk::AccelerationStructureGeometryKHR<'static> {
        let aabbs = vk::AccelerationStructureGeometryAabbsDataKHR::default()
            .stride(AABB_QUERY_STRIDE)
            .data(vk::DeviceOrHostAddressConstKHR {
                device_address: address,
            });
        vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::AABBS)
            .geometry(vk::AccelerationStructureGeometryDataKHR { aabbs })
            .flags(vk::GeometryFlagsKHR::NO_DUPLICATE_ANY_HIT_INVOCATION)
    }

    fn instance_geometry(address: u64) -> vk::AccelerationStructureGeometryKHR<'static> {
        let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default().data(
            vk::DeviceOrHostAddressConstKHR {
                device_address: address,
            },
        );
        vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR { instances })
    }

    fn build_info<'a>(
        ty: vk::AccelerationStructureTypeKHR,
        geometry: &'a [vk::AccelerationStructureGeometryKHR<'a>],
    ) -> vk::AccelerationStructureBuildGeometryInfoKHR<'a> {
        vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(ty)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .flags(vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_BUILD)
            .geometries(geometry)
    }

    pub(crate) fn sizes(gpu: &Gpu, count: u32) -> [u64; 3] {
        let measure = |ty, geometry, count| {
            let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
            let geometries = [geometry];
            unsafe {
                gpu.accel.get_acceleration_structure_build_sizes(
                    vk::AccelerationStructureBuildTypeKHR::DEVICE,
                    &Self::build_info(ty, &geometries),
                    &[count],
                    &mut sizes,
                );
            }
            sizes
        };
        let blas = measure(
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
            Self::aabbs(0),
            count,
        );
        let tlas = measure(
            vk::AccelerationStructureTypeKHR::TOP_LEVEL,
            Self::instance_geometry(0),
            1,
        );
        [
            blas.acceleration_structure_size,
            tlas.acceleration_structure_size,
            blas.build_scratch_size.max(tlas.build_scratch_size) + gpu.scratch_alignment - 1,
        ]
    }

    pub(crate) fn new(gpu: &mut Gpu, offset: u64, count: u32) -> Result<Self> {
        if count == 0
            || !offset.is_multiple_of(8)
            || offset
                .checked_add(u64::from(count) * AABB_QUERY_STRIDE)
                .is_none()
        {
            return Err(Error::InvalidInput("invalid AABB query table"));
        }
        let [bottom, top, scratch_bytes] = Self::sizes(gpu, count);
        let blas = allocate_acceleration_structure(
            gpu,
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
            bottom,
        )?;
        let tlas =
            allocate_acceleration_structure(gpu, vk::AccelerationStructureTypeKHR::TOP_LEVEL, top)?;
        let record = vk::AccelerationStructureInstanceKHR {
            transform: vk::TransformMatrixKHR {
                matrix: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.],
            },
            instance_custom_index_and_mask: vk::Packed24_8::new(0, 0xff),
            instance_shader_binding_table_record_offset_and_flags: vk::Packed24_8::new(0, 0),
            acceleration_structure_reference: vk::AccelerationStructureReferenceKHR {
                device_handle: blas.address(),
            },
        };
        // Vulkan 实例记录的 64 字节均已初始化。
        let bytes = unsafe {
            std::slice::from_raw_parts((&raw const record).cast::<u8>(), size_of_val(&record))
        };
        let instance = Buffer::upload(
            gpu,
            bytes,
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
        )?;
        let scratch = Buffer::new(
            gpu,
            scratch_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            false,
        )?;
        Ok(Self {
            tlas,
            blas,
            instance,
            scratch,
            offset,
            count,
        })
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.blas.storage.as_ref().unwrap().size
            + self.tlas.storage.as_ref().unwrap().size
            + self.instance.size
            + self.scratch.size
    }

    // 调用方已等到最后一次建树与查询完成。只有 64 B 实例还可能有待提交的上传。
    pub(crate) fn release_after_frame(self, gpu: &mut Gpu) {
        gpu.retire(self.instance);
    }

    pub(crate) fn workspace_end(&self) -> u64 {
        self.offset + u64::from(self.count) * AABB_QUERY_STRIDE
    }

    pub(crate) fn bind(&self, gpu: &Gpu, set: vk::DescriptorSet) {
        let structures = [self.tlas.raw];
        let mut info = vk::WriteDescriptorSetAccelerationStructureKHR::default()
            .acceleration_structures(&structures);
        let write = vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(AABB_QUERY_BINDING)
            .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
            .descriptor_count(1)
            .push_next(&mut info);
        unsafe { gpu.device.update_descriptor_sets(&[write], &[]) };
    }

    pub(crate) fn record(&self, gpu: &Gpu, cmd: vk::CommandBuffer, workspace: u64) {
        let stage = vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR;
        let ray = vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR;
        let read = vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR;
        let write = vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR;
        let barrier = |src, dst, src_access, dst_access| unsafe {
            gpu.device.cmd_pipeline_barrier(
                cmd,
                src,
                dst,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(src_access)
                    .dst_access_mask(dst_access)],
                &[],
                &[],
            );
        };
        let scratch = vk::DeviceOrHostAddressKHR {
            device_address: align_up(self.scratch.address(), gpu.scratch_alignment),
        };
        let build = |structure: &AccelerationStructure, ty, geometry, count| unsafe {
            let geometries = [geometry];
            let info = Self::build_info(ty, &geometries)
                .dst_acceleration_structure(structure.raw)
                .scratch_data(scratch);
            let range =
                vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(count);
            gpu.accel
                .cmd_build_acceleration_structures(cmd, &[info], &[&[range]]);
        };
        barrier(
            vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER | ray | stage,
            stage,
            vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE | read | write,
            vk::AccessFlags::SHADER_READ | read | write,
        );
        build(
            &self.blas,
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
            Self::aabbs(workspace + self.offset),
            self.count,
        );
        barrier(stage, stage, write, read | write);
        build(
            &self.tlas,
            vk::AccelerationStructureTypeKHR::TOP_LEVEL,
            Self::instance_geometry(self.instance.address()),
            1,
        );
        barrier(stage, ray, write, read);
    }
}

/// 可跨顶层场景提交复用的三角形 BLAS。
type TriangleBlas = AccelerationStructure;

/// 由动态模板目录独占的局部几何。发布实例仅借用目录的设备地址表。
pub(crate) struct QuadTemplate {
    pub(crate) instance_mask: u8,
    pub(crate) quad_count: u32,
    pub(crate) lights: Option<crate::lights::Tree>,
    blas: AccelerationStructure,
    attributes: Buffer,
    pub(crate) micromap: vk::MicromapEXT,
    pub(crate) hit_record: u32,
    pub(crate) record_count: u32,
}
pub(crate) struct TemplateCatalog {
    pub(crate) geometries: Vec<QuadTemplate>,
    pub(crate) _skins: Vec<Buffer>,
    table: Buffer,
}
impl TemplateCatalog {
    pub(crate) fn prepare_table(gpu: &mut Gpu, geometries: &[QuadTemplate]) -> Result<Buffer> {
        if geometries.is_empty() {
            return Err(Error::InvalidInput("invalid template catalog"));
        }
        let addresses = geometries
            .iter()
            .map(|g| g.table_entry())
            .collect::<Vec<_>>();
        address_table(gpu, &addresses)
    }
    pub(crate) fn new(table: Buffer, geometries: Vec<QuadTemplate>, skins: Vec<Buffer>) -> Self {
        Self {
            geometries,
            table,
            _skins: skins,
        }
    }
}
fn address_table(gpu: &mut Gpu, addresses: &[[u64; 3]]) -> Result<Buffer> {
    gpu.scene_upload(
        bytemuck::cast_slice(addresses),
        vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS | vk::BufferUsageFlags::STORAGE_BUFFER,
    )
}
/// 设备内部唯一拥有的 BLAS 与着色属性。
impl QuadTemplate {
    pub(crate) fn recycle(self, s: &mut crate::submission::Spares) {
        self.blas.recycle(s);
        s.put(self.attributes);
        if let Some(tree) = self.lights {
            tree.recycle(s);
        }
    }
    fn table_entry(&self) -> [u64; 3] {
        [
            self.blas.address(),
            self.attributes.address(),
            (u64::from(self.instance_mask) << 56)
                | (u64::from(self.blas.instance_flags.as_raw()) << 24)
                | u64::from(self.hit_record),
        ]
    }
}
pub struct RtScene {
    // TLAS 必须先于其引用的 BLAS 销毁。
    pub tlas: AccelerationStructure,
    _blas: Vec<TriangleBlas>,

    pub vertices: Buffer,
    _storage: Option<Buffer>,
    pub storage: vk::Buffer,
    pub(crate) geometry_ids: Vec<crate::RayGeometry>,
}

impl RtScene {
    pub(crate) fn recycle(self, s: &mut crate::submission::Spares) {
        self.tlas.recycle(s);
        s.put(self.vertices);
        if let Some(b) = self._storage {
            s.put(b);
        }
    }

    /// 上传三角形场景并构建底层与顶层加速结构。
    pub fn new(
        gpu: &mut Gpu,
        scene: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        opaque: bool,
    ) -> Result<Self> {
        let count = u32::try_from(scene.triangles.len())
            .ok()
            .filter(|&n| n <= u32::MAX / 3)
            .ok_or(Error::InvalidInput("invalid triangle count"))?;
        if scene.storage.is_empty() {
            return Err(Error::InvalidInput("empty scene storage"));
        }
        let vertices = Buffer::upload(
            gpu,
            if count == 0 {
                &[0; 16]
            } else {
                bytemuck::cast_slice(scene.triangles)
            },
            vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
        )?;
        let storage = Buffer::upload(gpu, scene.storage, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        if (instances.is_empty() != scene.triangles.is_empty()) || instances.len() > (1 << 24) {
            return Err(Error::InvalidInput("invalid instance count"));
        }
        let mut bottom = Vec::with_capacity(instances.len());
        for desc in instances {
            let range = &desc.triangles;
            if range.is_empty() || range.end > count {
                return Err(Error::InvalidInput("invalid instance triangle range"));
            }
            let blas = Self::build_blas(
                gpu,
                vertices.address() + u64::from(range.start) * 48,
                range.len() as u32,
                opaque,
            )?;
            bottom.push(blas);
        }
        let instances = bottom
            .iter()
            .zip(instances)
            .map(|(blas, i)| (blas, i.transform, 0));
        let mut scene = Self::assemble(gpu, vertices, storage, instances)?;
        scene._blas = bottom;
        Ok(scene)
    }

    fn build_blas(gpu: &mut Gpu, address: u64, count: u32, opaque: bool) -> Result<TriangleBlas> {
        let triangles = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
            .vertex_format(vk::Format::R32G32B32_SFLOAT)
            .vertex_data(vk::DeviceOrHostAddressConstKHR {
                device_address: address,
            })
            .vertex_stride(16) // AS builder 只读取 xyz，w 由应用定义。
            .max_vertex(count * 3 - 1)
            .index_type(vk::IndexType::NONE_KHR);
        Self::build_triangles(gpu, triangles, count, opaque)
    }

    fn build_triangles(
        gpu: &mut Gpu,
        triangles: vk::AccelerationStructureGeometryTrianglesDataKHR<'_>,
        count: u32,
        opaque: bool,
    ) -> Result<AccelerationStructure> {
        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
            .flags(if opaque {
                vk::GeometryFlagsKHR::OPAQUE
            } else {
                vk::GeometryFlagsKHR::empty()
            })
            .geometry(vk::AccelerationStructureGeometryDataKHR { triangles });
        let blas = build_acceleration_structure(
            gpu,
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
            &[geometry],
            &[count],
            |_| {},
        )?;

        Ok(blas)
    }

    pub(crate) fn indexed_quads(
        gpu: &mut Gpu,
        quads: &[[[f32; 3]; 4]],
        indices: &mut Option<Buffer>,
        opaque: bool,
        attributes: &[u8],
        binding: Option<&crate::micromap::Binding>,
        cull_back_faces: bool,
    ) -> Result<QuadTemplate> {
        let count =
            u32::try_from(quads.len()).map_err(|_| Error::InvalidInput("too many quads"))?;
        Self::indexed_quad_groups(
            gpu,
            quads,
            indices,
            attributes,
            &[(count, opaque, binding)],
            cull_back_faces,
        )
    }

    pub(crate) fn indexed_quad_groups(
        gpu: &mut Gpu,
        quads: &[[[f32; 3]; 4]],
        indices: &mut Option<Buffer>,
        attributes: &[u8],
        groups: &[(u32, bool, Option<&crate::micromap::Binding>)],
        cull_back_faces: bool,
    ) -> Result<QuadTemplate> {
        let count = u32::try_from(quads.len())
            .ok()
            .filter(|n| *n > 0 && *n <= u32::MAX / 4)
            .ok_or(Error::InvalidInput("invalid quad count"))?;
        if attributes.is_empty()
            || groups.is_empty()
            || groups.iter().map(|g| u64::from(g.0)).sum::<u64>() != u64::from(count)
        {
            return Err(Error::InvalidInput("invalid grouped quad ranges"));
        }
        let usage = vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
            | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR;
        let largest_group = groups.iter().map(|g| g.0).max().unwrap();
        if indices
            .as_ref()
            .is_none_or(|buffer| buffer.size < u64::from(largest_group) * 24)
        {
            let capacity = largest_group.next_power_of_two().min(u32::MAX / 4);
            let words: Vec<_> = (0..capacity)
                .flat_map(|i| [0, 1, 2, 0, 2, 3].map(|v| 4 * i + v))
                .collect();
            let next = Buffer::upload(gpu, bytemuck::cast_slice(&words), usage)?;
            if let Some(old) = indices.replace(next) {
                gpu.retire(old);
            }
        }
        let index_address = indices.as_ref().unwrap().address();
        let vertices = gpu.input(bytemuck::cast_slice(quads), 16)?;
        let mut opacity: Vec<_> = groups
            .iter()
            .map(|g| g.2.map(|binding| binding.geometry()))
            .collect();
        let mut geometries = Vec::with_capacity(groups.len());
        let mut counts = Vec::with_capacity(groups.len());
        let mut first = 0u64;
        for (&(n, opaque, _), map) in groups.iter().zip(&mut opacity) {
            // 每段共享从零开始的 quad 索引。空段保留 GeometryIndex 和 SBT 的对应关系。
            let offset = if n == 0 {
                0
            } else {
                first * size_of::<[[f32; 3]; 4]>() as u64
            };
            let mut triangles = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                .vertex_format(vk::Format::R32G32B32_SFLOAT)
                .vertex_stride(12)
                .max_vertex((4 * n).saturating_sub(1))
                .vertex_data(vk::DeviceOrHostAddressConstKHR {
                    device_address: vertices.address() + offset,
                })
                .index_type(vk::IndexType::UINT32)
                .index_data(vk::DeviceOrHostAddressConstKHR {
                    device_address: index_address,
                });
            if let Some(info) = map {
                triangles = triangles.push_next(info);
            }
            geometries.push(
                vk::AccelerationStructureGeometryKHR::default()
                    .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
                    .flags(if opaque {
                        vk::GeometryFlagsKHR::OPAQUE
                    } else {
                        vk::GeometryFlagsKHR::empty()
                    })
                    .geometry(vk::AccelerationStructureGeometryDataKHR { triangles }),
            );
            counts.push(2 * n);
            first += u64::from(n);
        }
        let attributes = gpu.scene_upload(
            attributes,
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS | vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let mut blas = build_acceleration_structure(
            gpu,
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
            &geometries,
            &counts,
            |_| {},
        )?;
        if cull_back_faces {
            blas.instance_flags = vk::GeometryInstanceFlagsKHR::empty();
        }
        Ok(QuadTemplate {
            instance_mask: 0xff,
            quad_count: count,
            lights: None,
            micromap: groups
                .iter()
                .filter_map(|g| g.2)
                .map(|b| b.map)
                .find(|&m| m != vk::MicromapEXT::null())
                .unwrap_or_default(),
            hit_record: 0,
            record_count: groups.len() as u32,
            blas,
            attributes,
        })
    }

    pub(crate) fn from_geometry(
        gpu: &mut Gpu,
        instances: &[(&QuadTemplate, [f32; 12])],
    ) -> Result<Self> {
        if instances.len() > 1 << 24 {
            return Err(Error::InvalidInput("invalid geometry instances"));
        }
        let mut addresses: Vec<u64> = instances
            .iter()
            .map(|(g, _)| g.attributes.address())
            .collect();
        if addresses.is_empty() {
            addresses.push(0);
        }
        let vertices = Buffer::upload(gpu, &[0; 16], vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let storage = Buffer::upload(
            gpu,
            bytemuck::cast_slice(&addresses),
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        Self::assemble(
            gpu,
            vertices,
            storage,
            instances.iter().map(|(g, t)| (&g.blas, *t, g.hit_record)),
        )
    }

    pub(crate) fn prepare_static(
        gpu: &mut Gpu,
        expand: &crate::instances::Expansion,
        templates: &[&QuadTemplate],
        placements: &[crate::Translation],
    ) -> Result<Option<crate::instances::Prefix>> {
        if placements.is_empty() {
            return Ok(None);
        }
        if placements.len() > 1 << 24
            || placements
                .iter()
                .any(|v| v.template as usize >= templates.len())
        {
            return Err(Error::InvalidInput("invalid static placement"));
        }
        let table = templates
            .iter()
            .map(|g| g.table_entry())
            .collect::<Vec<_>>();
        let table = address_table(gpu, &table)?;
        let mut buffers = expand.prepare(
            gpu,
            table.address(),
            crate::InstanceTransforms {
                translations: placements,
                ..Default::default()
            },
            0,
        )?;
        gpu.record(|_, cmd| expand.record(cmd, &mut buffers, None))?;
        gpu.after_frame(move |s| s.put(table));
        Ok(Some(crate::instances::Prefix {
            instances: buffers.instances,
            hits: buffers.hits,
            count: placements.len() as u32,
        }))
    }
    pub(crate) fn translated(
        gpu: &mut Gpu,
        expand: &crate::instances::Expansion,
        catalog: Option<&TemplateCatalog>,
        extra: Option<(crate::RayGeometry, &QuadTemplate)>,
        transforms: crate::InstanceTransforms,
        instance_data: &[u8],
        prefix: Option<&crate::instances::Prefix>,
    ) -> Result<Self> {
        let base = prefix.as_ref().map_or(0, |p| p.count as usize);
        let slots = catalog.map_or(0, |c| c.geometries.len()) + usize::from(extra.is_some());
        if base.saturating_add(transforms.len()) > 1 << 24
            || transforms
                .translations
                .iter()
                .any(|p| p.template as usize >= slots)
            || transforms
                .similarities
                .iter()
                .any(|p| p.template as usize >= slots || !p.scale.is_finite() || p.scale <= 0.)
            || transforms
                .affines
                .iter()
                .any(|p| p.template as usize >= slots)
        {
            return Err(Error::InvalidInput("invalid template placement"));
        }
        if transforms.len() == 0 {
            let Some(prefix) = prefix else {
                return Self::from_geometry(gpu, &[]);
            };
            // 静态覆盖可直接作为 TLAS 的输入，命中表随前缀共享。
            return Ok(Self {
                tlas: Self::build_tlas(
                    gpu,
                    prefix.instances.view().storage().address(),
                    prefix.count,
                    |_| {},
                )?,
                storage: prefix.hits.view().storage().raw,
                _storage: None,
                geometry_ids: Vec::new(),

                _blas: Vec::new(),

                vertices: gpu.scene_upload(&[0; 16], vk::BufferUsageFlags::STORAGE_BUFFER)?,
            });
        }
        let extended = if let Some((_, geometry)) = extra {
            let entries = catalog
                .into_iter()
                .flat_map(|c| &c.geometries)
                .chain(std::iter::once(geometry))
                .map(QuadTemplate::table_entry)
                .collect::<Vec<_>>();
            Some(address_table(gpu, &entries)?)
        } else {
            None
        };
        let table = extended
            .as_ref()
            .or_else(|| catalog.map(|c| &c.table))
            .ok_or(Error::InvalidInput("missing template catalog"))?;
        let mut buffers = expand.prepare(gpu, table.address(), transforms, base as u32)?;
        let tlas = Self::build_tlas(
            gpu,
            buffers.instances.view().storage().address(),
            (base + transforms.len()) as u32,
            |cmd| expand.record(cmd, &mut buffers, prefix),
        )?;
        gpu.after_frame(move |s| s.put(buffers.instances.into_inner()));
        if let Some(extended) = extended {
            gpu.retire(extended);
        }
        Ok(Self {
            tlas,

            _blas: Vec::new(),

            storage: buffers.hits.view().storage().raw,
            _storage: Some(buffers.hits.into_inner()),
            geometry_ids: extra.map(|(id, _)| id).into_iter().collect(),
            vertices: Buffer::upload(
                gpu,
                if instance_data.is_empty() {
                    &[0; 16]
                } else {
                    instance_data
                },
                vk::BufferUsageFlags::STORAGE_BUFFER,
            )?,
        })
    }
    fn build_tlas(
        gpu: &mut Gpu,
        instance_address: u64,
        count: u32,
        before: impl FnOnce(vk::CommandBuffer),
    ) -> Result<AccelerationStructure> {
        let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default()
            .array_of_pointers(false)
            .data(vk::DeviceOrHostAddressConstKHR {
                device_address: instance_address,
            });
        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR { instances });
        build_acceleration_structure(
            gpu,
            vk::AccelerationStructureTypeKHR::TOP_LEVEL,
            &[geometry],
            &[count],
            before,
        )
    }
    fn assemble<'a>(
        gpu: &mut Gpu,
        vertices: Buffer,
        storage: Buffer,
        instances: impl ExactSizeIterator<Item = (&'a TriangleBlas, [f32; 12], u32)>,
    ) -> Result<Self> {
        let mut records = Vec::with_capacity(instances.len());
        for (index, (blas, transform, record)) in instances.enumerate() {
            let instance = vk::AccelerationStructureInstanceKHR {
                transform: vk::TransformMatrixKHR { matrix: transform },
                instance_custom_index_and_mask: vk::Packed24_8::new(index as u32, 0xFF),
                instance_shader_binding_table_record_offset_and_flags: vk::Packed24_8::new(
                    record,
                    blas.instance_flags.as_raw() as u8,
                ),
                acceleration_structure_reference: vk::AccelerationStructureReferenceKHR {
                    device_handle: blas.address(),
                },
            };
            records.push(instance);
        }
        // Vulkan 定义该结构为紧密布局的 64 字节，所有字段已初始化。
        let instance_bytes = unsafe {
            std::slice::from_raw_parts(
                records.as_ptr().cast::<u8>(),
                std::mem::size_of_val(records.as_slice()),
            )
        };
        let instance_buffer = gpu.input(
            // 空 TLAS 的 primitiveCount 为零，输入地址仍取自有效缓冲区。
            if records.is_empty() {
                &[0; 64]
            } else {
                instance_bytes
            },
            16,
        )?;
        let tlas = Self::build_tlas(gpu, instance_buffer.address(), records.len() as u32, |_| {})?;
        Ok(Self {
            tlas,
            _blas: Vec::new(),

            vertices,
            storage: storage.raw,
            _storage: Some(storage),
            geometry_ids: Vec::new(),
        })
    }
}

pub(crate) struct RayPass {
    device: ash::Device,
    raw: vk::Pipeline,
    _sbt: Buffer,
    pub raygen: vk::StridedDeviceAddressRegionKHR,
    pub miss: vk::StridedDeviceAddressRegionKHR,
    pub hit: vk::StridedDeviceAddressRegionKHR,
    callable: vk::StridedDeviceAddressRegionKHR,
}

pub struct RtPipeline {
    pub(crate) evidence: Option<crate::evidence::Evidence>,
    device: ash::Device,
    pub(crate) main: RayPass,
    pub(crate) single: Option<RayPass>,
    pub(crate) main_extent: Option<vk::Extent2D>,
    pub(crate) following: Vec<RayPass>,
    pub(crate) bands: Option<crate::RayBands>,
    pub(crate) following_extents: Vec<[u32; 3]>,

    pub(crate) compute_before: Option<(usize, vk::Pipeline, [u32; 2])>,
    pub(crate) compute_dispatches: Vec<crate::RayComputeDispatch>,
    #[cfg(all(windows, feature = "streamline"))]
    pub(crate) guides: Option<RayPass>,
    pub(crate) pre_trace: Option<RayPass>,
    pub layout: vk::PipelineLayout,
    pub display: vk::Pipeline,
    pub encode: vk::Pipeline,
    pub encode_set: vk::DescriptorSet,
    pub(crate) meter: Option<crate::metering::Program>,
    pub set: vk::DescriptorSet,
    #[cfg(feature = "circular-bloom")]
    pub(crate) display_set: vk::DescriptorSet,
    descriptor_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    pub(crate) hit_count: u32,
}

impl RtPipeline {
    pub(crate) fn check_extents(gpu: &Gpu, variants: &RayProgramVariants<'_>) -> Result<()> {
        for [width, height, depth] in variants
            .main_extent
            .into_iter()
            .map(|[x, y]| [x, y, 1])
            .chain(variants.following_extents.iter().copied())
        {
            let limits =
                unsafe { gpu.instance.get_physical_device_properties(gpu.physical) }.limits;
            let max_axis = |axis: usize| {
                limits.max_compute_work_group_count[axis]
                    .saturating_mul(limits.max_compute_work_group_size[axis])
            };
            if width == 0
                || height == 0
                || width > max_axis(0)
                || height > max_axis(1)
                || depth == 0
                || depth > max_axis(2)
                || u64::from(width) * u64::from(height)
                    > u64::from(gpu.rt_properties.max_ray_dispatch_invocation_count)
                        / u64::from(depth)
            {
                return Err(Error::InvalidInput("invalid ray dispatch extent"));
            }
        }
        Ok(())
    }

    pub(crate) fn check_hit_record(&self, record: u32) -> Result<()> {
        if record >= self.hit_count {
            return Err(Error::InvalidInput("hit record outside pipeline SBT"));
        }
        Ok(())
    }
    /// 为光线追踪入口创建管线和着色器绑定表，可按需启用显示转换。
    pub fn new(
        gpu: &mut Gpu,
        variants: &RayProgramVariants<'_>,
        any_hit: Option<&[u8]>,
        display_program: Option<crate::DisplayProgram<'_>>,
        metered: bool,
        reconstruction: bool,
    ) -> Result<Self> {
        let program = &variants.program;
        let hit_count = variants.hit_constants.len().max(1);
        if hit_count > 1 << 24 {
            return Err(Error::InvalidInput(
                "hit record exceeds 24-bit instance offset",
            ));
        }
        let hit_count = hit_count as u32;
        unsafe {
            let use_display = display_program.is_some();
            let types = [
                vk::DescriptorType::ACCELERATION_STRUCTURE_KHR,
                vk::DescriptorType::STORAGE_IMAGE,
                vk::DescriptorType::STORAGE_IMAGE,
                vk::DescriptorType::STORAGE_BUFFER,
                vk::DescriptorType::STORAGE_BUFFER,
                vk::DescriptorType::UNIFORM_BUFFER,
                vk::DescriptorType::SAMPLED_IMAGE,
                vk::DescriptorType::SAMPLED_IMAGE,
                vk::DescriptorType::SAMPLED_IMAGE,
                vk::DescriptorType::STORAGE_BUFFER,
            ];
            let multipass = !variants.following.is_empty();
            Self::check_extents(gpu, variants)?;
            if let Some(bands) = &variants.bands
                && (!multipass
                    || bands.max_pixels == 0
                    || bands.stride == 0
                    || variants.main_extent.is_some()
                    || variants.guides.is_some()
                    || variants.compute_before.is_some()
                    || variants.aabb_query.is_some()
                    || variants.single.is_some())
            {
                return Err(Error::InvalidInput("incompatible banded ray sequence"));
            }
            let mut bands = variants.bands.clone();
            if let Some(plan) = &mut bands {
                let mut memory = vk::PhysicalDeviceMaintenance3Properties::default();
                let mut properties =
                    vk::PhysicalDeviceProperties2::default().push_next(&mut memory);
                gpu.instance
                    .get_physical_device_properties2(gpu.physical, &mut properties);
                let limits = properties.properties.limits;
                plan.constrain(
                    u64::from(limits.max_storage_buffer_range)
                        .min(memory.max_memory_allocation_size) as u32,
                    gpu.rt_properties.max_ray_dispatch_invocation_count,
                    std::array::from_fn(|axis| {
                        limits.max_compute_work_group_count[axis]
                            .saturating_mul(limits.max_compute_work_group_size[axis])
                    }),
                )?;
            }
            if variants.single.is_some()
                && (!multipass
                    || variants.aabb_query.is_some()
                    || variants.compute_before.is_some())
            {
                return Err(Error::InvalidInput(
                    "single-pass alternative requires a pure ray sequence",
                ));
            }
            if variants.aabb_query.is_some() && !multipass {
                return Err(Error::InvalidInput(
                    "AABB query requires a following ray pass",
                ));
            }
            if let Some((index, _, group)) = variants.compute_before {
                let limits = gpu
                    .instance
                    .get_physical_device_properties(gpu.physical)
                    .limits;
                if index >= variants.following.len()
                    || (variants.compute_dispatches.is_empty() && group.contains(&0))
                    || variants.compute_dispatches.iter().any(|dispatch| {
                        dispatch
                            .groups
                            .into_iter()
                            .zip(limits.max_compute_work_group_count)
                            .any(|(size, max)| size == 0 || size > max)
                    })
                {
                    return Err(Error::InvalidInput(
                        "invalid compute pass placement or group size",
                    ));
                }
            }
            let mut bindings: Vec<_> = types
                .iter()
                .chain(multipass.then_some(&vk::DescriptorType::STORAGE_BUFFER))
                .enumerate()
                .filter(|(binding, _)| use_display || *binding != 2)
                .map(|(binding, &ty)| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding as u32)
                        .descriptor_type(ty)
                        .descriptor_count(1)
                        .stage_flags(
                            (if variants.compute_before.is_some() && matches!(binding, 5 | 10) {
                                vk::ShaderStageFlags::COMPUTE
                            } else {
                                vk::ShaderStageFlags::empty()
                            }) | match binding {
                                1 if use_display => {
                                    vk::ShaderStageFlags::RAYGEN_KHR | vk::ShaderStageFlags::COMPUTE
                                }
                                3..=8 => {
                                    vk::ShaderStageFlags::RAYGEN_KHR
                                        | vk::ShaderStageFlags::MISS_KHR
                                        | vk::ShaderStageFlags::CLOSEST_HIT_KHR
                                        | vk::ShaderStageFlags::ANY_HIT_KHR
                                }
                                9 => {
                                    vk::ShaderStageFlags::RAYGEN_KHR
                                        | vk::ShaderStageFlags::CLOSEST_HIT_KHR
                                }
                                2 => vk::ShaderStageFlags::COMPUTE,
                                _ => vk::ShaderStageFlags::RAYGEN_KHR,
                            },
                        )
                })
                .collect();
            if variants.aabb_query.is_some() {
                bindings.push(
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(AABB_QUERY_BINDING)
                        .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR),
                );
            }
            if reconstruction {
                bindings.extend((11..18).map(|binding| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR)
                }));
            }
            bindings.extend(
                [
                    (18, vk::DescriptorType::STORAGE_BUFFER),
                    (19, vk::DescriptorType::SAMPLED_IMAGE),
                    (20, vk::DescriptorType::SAMPLER),
                    (21, vk::DescriptorType::SAMPLED_IMAGE),
                    (22, vk::DescriptorType::STORAGE_BUFFER),
                    (23, vk::DescriptorType::SAMPLER),
                    (24, vk::DescriptorType::SAMPLED_IMAGE),
                ]
                .map(|(binding, ty)| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(ty)
                        .descriptor_count(1)
                        .stage_flags(
                            vk::ShaderStageFlags::RAYGEN_KHR
                                | vk::ShaderStageFlags::MISS_KHR
                                | vk::ShaderStageFlags::CLOSEST_HIT_KHR
                                | vk::ShaderStageFlags::ANY_HIT_KHR,
                        )
                }),
            );
            let device = gpu.device.clone();
            #[cfg(feature = "atmosphere")]
            bindings.extend(
                [
                    (25, vk::DescriptorType::UNIFORM_BUFFER, 1),
                    (26, vk::DescriptorType::STORAGE_BUFFER, 1),
                    (27, vk::DescriptorType::SAMPLED_IMAGE, 1),
                    (28, vk::DescriptorType::SAMPLED_IMAGE, 1),
                    (29, vk::DescriptorType::SAMPLED_IMAGE, 1),
                    (30, vk::DescriptorType::SAMPLED_IMAGE, 1),
                    (31, vk::DescriptorType::SAMPLER, 1),
                ]
                .map(|(binding, ty, count)| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(ty)
                        .descriptor_count(count)
                        .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR)
                }),
            );
            if !program.callables.is_empty() {
                for binding in &mut bindings {
                    if binding
                        .stage_flags
                        .contains(vk::ShaderStageFlags::RAYGEN_KHR)
                    {
                        binding.stage_flags |= vk::ShaderStageFlags::CALLABLE_KHR;
                    }
                }
            }
            let descriptor_layout = gpu.device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let descriptor_layout = scopeguard::guard(descriptor_layout, |v| {
                device.destroy_descriptor_set_layout(v, None)
            });
            let display_sets = if cfg!(feature = "circular-bloom") && use_display {
                2
            } else {
                1
            };
            let composite = metered && cfg!(feature = "overlay");
            let set_count = display_sets + u32::from(composite);
            let sizes = [
                vk::DescriptorPoolSize {
                    ty: types[0],
                    descriptor_count: 1 + u32::from(variants.aabb_query.is_some()),
                },
                vk::DescriptorPoolSize {
                    ty: types[1],
                    descriptor_count: 1 + u32::from(use_display) + 7 * u32::from(reconstruction),
                },
                vk::DescriptorPoolSize {
                    ty: types[3],
                    descriptor_count: 5
                        + u32::from(multipass)
                        + 2 * u32::from(cfg!(feature = "atmosphere")),
                },
                vk::DescriptorPoolSize {
                    ty: types[6],
                    descriptor_count: 6 + 8 * u32::from(cfg!(feature = "atmosphere")),
                },
                vk::DescriptorPoolSize {
                    ty: types[5],
                    descriptor_count: 1 + 2 * u32::from(cfg!(feature = "atmosphere")),
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLER,
                    descriptor_count: 2 + u32::from(cfg!(feature = "atmosphere")),
                },
            ]
            .map(|mut size| {
                size.descriptor_count *= set_count;
                size
            });
            let descriptor_pool = gpu.device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(set_count)
                    .pool_sizes(&sizes),
                None,
            )?;
            let descriptor_pool =
                scopeguard::guard(descriptor_pool, |v| device.destroy_descriptor_pool(v, None));
            let layouts = [*descriptor_layout];
            let sets = gpu.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(*descriptor_pool)
                    .set_layouts(&vec![*descriptor_layout; set_count as usize]),
            )?;
            let set = sets[0];
            let meter_bytes = if metered {
                crate::metering::PUSH_SIZE
            } else {
                0
            };
            let dispatch_bytes = if variants.compute_dispatches.is_empty() {
                0
            } else {
                16
            };
            let push_size = meter_bytes.max(dispatch_bytes);
            let push = [
                vk::PushConstantRange::default()
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
                    .size(push_size),
                vk::PushConstantRange::default()
                    .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR)
                    .offset(96)
                    .size(16),
            ];
            const {
                assert!(crate::metering::PUSH_SIZE <= 96);
            }
            let ranges =
                &push[usize::from(push_size == 0)..1 + usize::from(variants.bands.is_some())];
            let layout = gpu.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&layouts)
                    .push_constant_ranges(ranges),
                None,
            )?;

            let layout = scopeguard::guard(layout, |v| device.destroy_pipeline_layout(v, None));
            let rows = &variants.hit_constants;
            let entries = constant_entries(rows.clone().next().map_or(0, |r| r.len() as u32));
            let hits = hit_specializations(rows.clone(), &entries);
            let coverage = any_hit.map(|code| {
                let prefix = variants.any_hit_constants.min(entries.len());
                (code, hit_specializations(rows.clone(), &entries[..prefix]))
            });
            let coverage = coverage.as_ref().map(|(code, table)| (*code, table));
            let mut build = |raygen: &[u8], settings: &[u32]| {
                RayPass::new(
                    gpu,
                    *layout,
                    &hits,
                    coverage,
                    [raygen, program.miss, program.closest_hit],
                    program.callables,
                    settings,
                )
            };
            let mut indexed = Vec::new();
            let settings = if variants.indexed_passes {
                indexed.extend_from_slice(program.specialization);
                indexed.push(0);
                indexed.as_slice()
            } else {
                program.specialization
            };
            let main = build(program.raygen, settings)?;
            let single = variants
                .single
                .map(|shader| build(shader, program.specialization))
                .transpose()?;
            let mut following = Vec::with_capacity(variants.following.len());
            for &shader in variants.following {
                let settings = if let Some(index) = indexed.last_mut() {
                    *index += 1;
                    indexed.as_slice()
                } else {
                    program.specialization
                };
                following.push(build(shader, settings)?);
            }
            let guides = variants
                .guides
                .map(|stages| RayPass::new(gpu, *layout, &hits, coverage, stages, &[], &[]))
                .transpose()?;
            let pre_trace = variants
                .pre_trace
                .map(|(stages, specialize)| {
                    let uniform;
                    let closest = if specialize {
                        &hits
                    } else {
                        uniform = hit_specializations(rows.clone(), &[]);
                        &uniform
                    };
                    RayPass::new(gpu, *layout, closest, coverage, stages, &[], &[])
                })
                .transpose()?;
            let compute = variants
                .compute_before
                .map(|(index, shader, group)| {
                    crate::compute::create_pipeline(&device, *layout, shader, c"compute_main").map(
                        |pipeline| {
                            (
                                index,
                                scopeguard::guard(pipeline, |p| device.destroy_pipeline(p, None)),
                                group,
                            )
                        },
                    )
                })
                .transpose()?;
            use ash::vk::Handle;
            let stacks = |pass: &RayPass, callables| {
                crate::evidence::group_stack_sizes(
                    gpu,
                    pass.raw,
                    hit_count,
                    any_hit.is_some(),
                    callables,
                )
            };
            let evidence = crate::evidence::Evidence::new(
                gpu,
                variants,
                any_hit,
                serde_json::json!({
                    "main":format!("0x{:x}", main.raw.as_raw()),
                    "single":single.as_ref().map(|p|format!("0x{:x}",p.raw.as_raw())),
                    "groupStackBytes": {
                        "main": stacks(&main,program.callables.len()),
                        "single": single.as_ref().map(|p|stacks(p,program.callables.len())),
                        "following": following.iter().map(|p|stacks(p,program.callables.len())).collect::<Vec<_>>(),
                        "guides": guides.as_ref().map(|p|stacks(p,0)),
                        "pre_trace": pre_trace.as_ref().map(|p|stacks(p,0)),
                    },
                    "compilerStatistics": {
                        "main": crate::evidence::compiler_statistics(gpu, main.raw)?,
                        "guides": guides.as_ref().map(|p|crate::evidence::compiler_statistics(gpu,p.raw)).transpose()?,
                    },
                    "following":following.iter().map(|p|format!("0x{:x}",p.raw.as_raw())).collect::<Vec<_>>(),
                    "guides":guides.as_ref().map(|p|format!("0x{:x}",p.raw.as_raw())),
                    "closestHitStages":hits.specs.len(),
                    "anyHitStages":coverage.map_or(0, |(_, table)|table.specs.len()),
                    "preTraceClosestHitStages":variants.pre_trace.map(|(_, specialize)|if specialize { hits.specs.len() } else { 1 }),
                    "pre_trace":pre_trace.as_ref().map(|p|format!("0x{:x}",p.raw.as_raw())),
                }),
            )?;
            let meter = metered
                .then(|| crate::metering::Program::new(gpu, *layout, reconstruction))
                .transpose()?;
            let encode = if composite {
                crate::compute::create_pipeline(&device, *layout, drt::ENCODE_SPV, c"encode_main")?
            } else {
                vk::Pipeline::null()
            };
            let encode = scopeguard::guard(encode, |v| device.destroy_pipeline(v, None));
            let display = if let Some(shader) = display_program {
                crate::compute::create_pipeline(&device, *layout, shader.spirv, shader.entry)?
            } else {
                vk::Pipeline::null()
            };
            Ok(Self {
                evidence,
                device: gpu.device.clone(),
                main,
                single,
                main_extent: variants
                    .main_extent
                    .map(|[width, height]| vk::Extent2D { width, height }),
                following,
                bands,
                following_extents: variants.following_extents.clone(),
                compute_before: compute
                    .map(|(i, p, g)| (i, scopeguard::ScopeGuard::into_inner(p), g)),
                compute_dispatches: variants.compute_dispatches.to_vec(),
                #[cfg(all(windows, feature = "streamline"))]
                guides,
                pre_trace,
                meter,
                display,
                layout: scopeguard::ScopeGuard::into_inner(layout),
                set,
                #[cfg(feature = "circular-bloom")]
                display_set: sets[display_sets as usize - 1],
                encode: scopeguard::ScopeGuard::into_inner(encode),
                encode_set: *sets.last().expect("allocated descriptor sets"),
                descriptor_layout: scopeguard::ScopeGuard::into_inner(descriptor_layout),
                descriptor_pool: scopeguard::ScopeGuard::into_inner(descriptor_pool),
                hit_count,
            })
        }
    }

    pub(crate) fn bind_lights(&self, buffer: vk::Buffer) {
        let buffers = [vk::DescriptorBufferInfo::default()
            .buffer(buffer)
            .range(vk::WHOLE_SIZE)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(9)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&buffers)];
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
    }
    /// 更新场景、帧图像和应用缓冲区的描述符绑定。
    pub fn bind_resources(
        &mut self,
        scene: &RtScene,
        params: &Buffer,
        hdr: vk::ImageView,
        display: Option<vk::ImageView>,
    ) {
        unsafe {
            let acceleration_structures = [scene.tlas.raw];
            let mut acceleration = vk::WriteDescriptorSetAccelerationStructureKHR::default()
                .acceleration_structures(&acceleration_structures);
            let images = [
                [vk::DescriptorImageInfo::default()
                    .image_view(hdr)
                    .image_layout(vk::ImageLayout::GENERAL)],
                [vk::DescriptorImageInfo::default()
                    .image_view(display.unwrap_or_default())
                    .image_layout(vk::ImageLayout::GENERAL)],
            ];
            let buffers = [scene.vertices.raw, scene.storage, params.raw].map(|buffer| {
                [vk::DescriptorBufferInfo::default()
                    .buffer(buffer)
                    .offset(0)
                    .range(vk::WHOLE_SIZE)]
            });
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                    .descriptor_count(1)
                    .push_next(&mut acceleration),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&images[0]),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(3)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&buffers[0]),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(4)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&buffers[1]),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(5)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .buffer_info(&buffers[2]),
            ];
            self.device.update_descriptor_sets(&writes, &[]);
            if display.is_some() {
                self.device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(self.set)
                        .dst_binding(2)
                        .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                        .image_info(&images[1])],
                    &[],
                );
            }
        }
    }
}

impl Drop for RtPipeline {
    fn drop(&mut self) {
        unsafe {
            if let Some((_, pipeline, _)) = self.compute_before {
                self.device.destroy_pipeline(pipeline, None);
            }
            self.device.destroy_pipeline(self.display, None);
            self.device.destroy_pipeline(self.encode, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_pool(self.descriptor_pool, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_layout, None);
        }
    }
}

fn constant_entries(count: u32) -> Vec<vk::SpecializationMapEntry> {
    (0..count)
        .map(|id| vk::SpecializationMapEntry {
            constant_id: id,
            offset: id * 4,
            size: 4,
        })
        .collect::<Vec<_>>()
}

// 同一管线的主路径、各次派发和导引复用此表。indices 始终与 SBT 等长。
struct HitStages<'a> {
    specs: Vec<vk::SpecializationInfo<'a>>,
    indices: Vec<u32>,
}

// 阶段按键第一次出现的顺序编号。命中组保留原顺序，不能按去重后的序号建 SBT。
fn hit_specializations<'a>(
    rows: std::slice::ChunksExact<'a, u32>,
    entries: &'a [vk::SpecializationMapEntry],
) -> HitStages<'a> {
    if entries.is_empty() || rows.len() == 0 {
        return HitStages {
            specs: vec![vk::SpecializationInfo::default()],
            indices: vec![0; rows.len().max(1)],
        };
    }
    let mut keys = std::collections::BTreeMap::new();
    let mut specs = Vec::new();
    let mut indices = Vec::with_capacity(rows.len());
    for row in rows {
        let key = &row[..entries.len()];
        let index = keys.entry(key).or_insert_with(|| {
            let index = specs.len() as u32;
            specs.push(
                vk::SpecializationInfo::default()
                    .map_entries(entries)
                    .data(bytemuck::cast_slice(key)),
            );
            index
        });
        indices.push(*index);
    }
    HitStages { specs, indices }
}

impl RayPass {
    fn new(
        gpu: &mut Gpu,
        layout: vk::PipelineLayout,
        hits: &HitStages<'_>,
        any_hit: Option<(&[u8], &HitStages<'_>)>,
        [raygen, miss, closest_hit]: [&[u8]; 3],
        callables: &[crate::CallableShader<'_>],
        settings: &[u32],
    ) -> Result<Self> {
        let device = gpu.device.clone();
        let hit_count = hits.indices.len() as u32;
        unsafe {
            let mut shaders = vec![
                (raygen, c"raygen_main", vk::ShaderStageFlags::RAYGEN_KHR),
                (miss, c"miss_main", vk::ShaderStageFlags::MISS_KHR),
            ];
            if let Some((bytes, _)) = any_hit {
                shaders.push((bytes, c"any_hit_main", vk::ShaderStageFlags::ANY_HIT_KHR));
            }
            shaders.push((
                closest_hit,
                c"closest_hit_main",
                vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            ));
            let mut modules = scopeguard::guard(Vec::new(), |modules| {
                for module in modules {
                    device.destroy_shader_module(module, None);
                }
            });
            for (bytes, _, _) in &shaders {
                let code = ash::util::read_spv(&mut Cursor::new(bytes))?;
                modules.push(gpu.device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&code),
                    None,
                )?);
            }
            let mut stages: Vec<_> = shaders
                .iter()
                .zip(modules.iter())
                .map(|((_, name, stage), &module)| {
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(*stage)
                        .module(module)
                        .name(name)
                })
                .collect();
            let entries = constant_entries(settings.len() as u32);
            let spec = vk::SpecializationInfo::default()
                .map_entries(&entries)
                .data(bytemuck::cast_slice(settings));
            stages[0] = stages[0].specialization_info(&spec);
            let unused = vk::SHADER_UNUSED_KHR;
            let closest = stages.pop().unwrap();
            let any = any_hit.map(|(_, table)| (stages.pop().unwrap(), table));
            let first_hit_stage = stages.len() as u32;
            stages.extend(
                hits.specs
                    .iter()
                    .map(|spec| closest.specialization_info(spec)),
            );
            let first_any_stage = stages.len() as u32;
            if let Some((stage, table)) = any {
                stages.extend(
                    table
                        .specs
                        .iter()
                        .map(|spec| stage.specialization_info(spec)),
                );
            }
            // 前两组为 raygen 和 miss，其余组与 hit SBT 记录一一对应。
            let mut groups: Vec<_> = (0..2)
                .map(|stage| {
                    vk::RayTracingShaderGroupCreateInfoKHR::default()
                        .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                        .general_shader(stage)
                        .closest_hit_shader(unused)
                        .any_hit_shader(unused)
                        .intersection_shader(unused)
                })
                .collect();
            groups.extend(hits.indices.iter().enumerate().map(|(record, &index)| {
                vk::RayTracingShaderGroupCreateInfoKHR::default()
                    .ty(vk::RayTracingShaderGroupTypeKHR::TRIANGLES_HIT_GROUP)
                    .general_shader(unused)
                    .closest_hit_shader(first_hit_stage + index)
                    .any_hit_shader(
                        any.map_or(unused, |(_, table)| first_any_stage + table.indices[record]),
                    )
                    .intersection_shader(unused)
            }));
            for callable in callables {
                let code = ash::util::read_spv(&mut Cursor::new(callable.spirv))?;
                let module = device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&code),
                    None,
                )?;
                modules.push(module);
                let index = stages.len() as u32;
                stages.push(
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::CALLABLE_KHR)
                        .module(module)
                        .name(callable.entry),
                );
                groups.push(
                    vk::RayTracingShaderGroupCreateInfoKHR::default()
                        .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                        .general_shader(index)
                        .closest_hit_shader(unused)
                        .any_hit_shader(unused)
                        .intersection_shader(unused),
                );
            }
            let info = vk::RayTracingPipelineCreateInfoKHR::default()
                .flags(
                    (if gpu.micromap_limits.is_some() {
                        vk::PipelineCreateFlags::RAY_TRACING_OPACITY_MICROMAP_EXT
                    } else {
                        vk::PipelineCreateFlags::empty()
                    }) | if gpu.executable_statistics {
                        vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR
                    } else {
                        vk::PipelineCreateFlags::empty()
                    },
                )
                .stages(&stages)
                .groups(&groups)
                .max_pipeline_ray_recursion_depth(1)
                .layout(layout);
            let raw =
                pipeline_build::create_ray_pipeline(&gpu.instance, &gpu.device, &gpu.rt, &info)?;
            drop(modules);
            let raw = scopeguard::guard(raw, |v| device.destroy_pipeline(v, None));

            // SBT 内容是驱动返回的 opaque group handles，不是 SPIR-V 字节。
            // record stride 对齐 handleAlignment，区域首地址对齐 baseAlignment。
            let p = gpu.rt_properties;
            let handle_size = p.shader_group_handle_size as u64;
            let stride = align_up(handle_size, p.shader_group_handle_alignment as u64);
            let base_alignment = u64::from(p.shader_group_base_alignment);
            let spacing = align_up(stride, base_alignment);
            let hit_bytes = stride * u64::from(hit_count);
            let callable_offset = align_up(2 * spacing + hit_bytes, base_alignment);
            let callable_bytes = stride * callables.len() as u64;
            let sbt = Buffer::resident(
                gpu,
                base_alignment - 1 + callable_offset + callable_bytes,
                vk::BufferUsageFlags::SHADER_BINDING_TABLE_KHR
                    | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            )?;
            let start = align_up(sbt.address(), base_alignment);
            let offset = start - sbt.address();
            let handles = gpu.rt.get_ray_tracing_shader_group_handles(
                *raw,
                0,
                groups.len() as u32,
                handle_size as usize * groups.len(),
            )?;
            let mut bytes = vec![0u8; sbt.size as usize];
            let record_offsets = [0, spacing]
                .into_iter()
                .chain((0..hit_count).map(|i| 2 * spacing + u64::from(i) * stride))
                .chain((0..callables.len()).map(|i| callable_offset + i as u64 * stride));
            for (record, handle) in record_offsets.zip(handles.chunks_exact(handle_size as usize)) {
                let dst = (offset + record) as usize;
                bytes[dst..dst + handle.len()].copy_from_slice(handle);
            }
            gpu.stage(&sbt, &bytes)?;
            let region = |index, size| vk::StridedDeviceAddressRegionKHR {
                device_address: start + index * spacing,
                stride,
                size,
            };
            Ok(Self {
                raw: scopeguard::ScopeGuard::into_inner(raw),
                device,
                _sbt: sbt,
                raygen: region(0, stride),
                miss: region(1, stride),
                hit: region(2, hit_bytes),
                callable: if callables.is_empty() {
                    vk::StridedDeviceAddressRegionKHR::default()
                } else {
                    vk::StridedDeviceAddressRegionKHR {
                        device_address: start + callable_offset,
                        stride,
                        size: callable_bytes,
                    }
                },
            })
        }
    }

    pub(crate) unsafe fn trace(&self, gpu: &Gpu, cmd: vk::CommandBuffer, extent: vk::Extent2D) {
        self.trace_layers(gpu, cmd, [extent.width, extent.height, 1]);
    }
    pub(crate) unsafe fn trace_layers(&self, gpu: &Gpu, cmd: vk::CommandBuffer, extent: [u32; 3]) {
        gpu.device
            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::RAY_TRACING_KHR, self.raw);
        gpu.rt.cmd_trace_rays(
            cmd,
            &self.raygen,
            &self.miss,
            &self.hit,
            &self.callable,
            extent[0],
            extent[1],
            extent[2],
        );
    }
}

impl Drop for RayPass {
    fn drop(&mut self) {
        unsafe { self.device.destroy_pipeline(self.raw, None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_stages_share_equal_rows_without_renumbering_records() {
        let words = [2, 7, 2, 9, 0, 7, 2, 7];
        let entries = [vk::SpecializationMapEntry::default(); 2];
        let closest = hit_specializations(words.chunks_exact(2), &entries);
        assert_eq!(closest.indices, [0, 1, 2, 0]);
        assert_eq!(closest.specs.len(), 3);
        assert_eq!(closest.specs[1].data_size, 8);
        assert_eq!(closest.specs[1].p_data, words[2..].as_ptr().cast());

        let any = hit_specializations(words.chunks_exact(2), &entries[..1]);
        assert_eq!(any.indices, [0, 0, 1, 0]);
        assert_eq!(any.specs.len(), 2);
        assert_eq!(any.specs[1].data_size, 4);
        assert_eq!(any.specs[1].p_data, words[4..].as_ptr().cast());

        let fog = hit_specializations(words.chunks_exact(2), &[]);
        assert_eq!(fog.specs.len(), 1);
        assert_eq!(fog.specs[0].map_entry_count, 0);
        assert_eq!(fog.indices, [0; 4]);
        let empty = hit_specializations([].chunks_exact(2), &entries);
        assert_eq!(empty.indices, [0]);
    }
}
