//! 场景上传 → BLAS/TLAS → 三个 shader group → SBT。
#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    Error, RayProgram, Result, TriangleScene,
    gpu::{Buffer, Gpu, align_up},
};
use ash::vk;
use std::{io::Cursor, rc::Rc};

pub struct AccelerationStructure {
    gpu: Rc<Gpu>,
    pub raw: vk::AccelerationStructureKHR,
    _storage: Buffer,
}

impl AccelerationStructure {
    /// 取得加速结构的设备地址。
    pub fn address(&self) -> u64 {
        unsafe {
            self.gpu.accel.get_acceleration_structure_device_address(
                &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                    .acceleration_structure(self.raw),
            )
        }
    }
}

impl Drop for AccelerationStructure {
    fn drop(&mut self) {
        unsafe {
            self.gpu
                .accel
                .destroy_acceleration_structure(self.raw, None);
        }
    }
}

fn build_acceleration_structure(
    gpu: &Rc<Gpu>,
    ty: vk::AccelerationStructureTypeKHR,
    geometry: vk::AccelerationStructureGeometryKHR<'_>,
    count: u32,
) -> Result<AccelerationStructure> {
    unsafe {
        let geometries = [geometry];
        let mut build = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(ty)
            .flags(vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .geometries(&geometries);
        let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
        gpu.accel.get_acceleration_structure_build_sizes(
            vk::AccelerationStructureBuildTypeKHR::DEVICE,
            &build,
            &[count],
            &mut sizes,
        );
        let storage = Buffer::new(
            gpu,
            sizes.acceleration_structure_size,
            vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            false,
        )?;
        let raw = gpu.accel.create_acceleration_structure(
            &vk::AccelerationStructureCreateInfoKHR::default()
                .buffer(storage.raw)
                .size(sizes.acceleration_structure_size)
                .ty(ty),
            None,
        )?;
        let result = AccelerationStructure {
            gpu: gpu.clone(),
            raw,
            _storage: storage,
        };
        let scratch = Buffer::new(
            gpu,
            sizes.build_scratch_size + gpu.scratch_alignment,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            false,
        )?;
        build.dst_acceleration_structure = raw;
        build.scratch_data = vk::DeviceOrHostAddressKHR {
            device_address: align_up(scratch.address(), gpu.scratch_alignment),
        };
        let ranges = [vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(count)];
        gpu.immediate(|cmd| {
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
                    .dst_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR)],
                &[],
                &[],
            );
        })?;
        Ok(result)
    }
}

pub struct RtScene {
    // TLAS 必须先于其引用的 BLAS 销毁。
    pub tlas: AccelerationStructure,
    _blas: Vec<AccelerationStructure>,
    pub vertices: Buffer,
    pub storage: Buffer,
}

impl RtScene {
    /// 上传三角形场景并构建底层与顶层加速结构。
    pub fn new(
        gpu: &Rc<Gpu>,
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
        let mut records = Vec::with_capacity(instances.len());
        for (index, desc) in instances.iter().enumerate() {
            let range = &desc.triangles;
            if range.is_empty() || range.end > count {
                return Err(Error::InvalidInput("invalid instance triangle range"));
            }
            let triangles = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                .vertex_format(vk::Format::R32G32B32_SFLOAT)
                .vertex_data(vk::DeviceOrHostAddressConstKHR {
                    device_address: vertices.address() + u64::from(range.start) * 48,
                })
                .vertex_stride(16) // AS builder 只读取 xyz，w 由应用定义。
                .max_vertex(range.len() as u32 * 3 - 1)
                .index_type(vk::IndexType::NONE_KHR);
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
                geometry,
                range.len() as u32,
            )?;

            let instance = vk::AccelerationStructureInstanceKHR {
                transform: vk::TransformMatrixKHR {
                    matrix: desc.transform,
                },
                instance_custom_index_and_mask: vk::Packed24_8::new(index as u32, 0xFF),
                instance_shader_binding_table_record_offset_and_flags: vk::Packed24_8::new(
                    0,
                    vk::GeometryInstanceFlagsKHR::TRIANGLE_FACING_CULL_DISABLE.as_raw() as u8,
                ),
                acceleration_structure_reference: vk::AccelerationStructureReferenceKHR {
                    device_handle: blas.address(),
                },
            };
            records.push(instance);
            bottom.push(blas);
        }
        // Vulkan 定义该结构为紧密布局的 64 字节，所有字段已初始化。
        let instance_bytes = unsafe {
            std::slice::from_raw_parts(
                records.as_ptr().cast::<u8>(),
                std::mem::size_of_val(records.as_slice()),
            )
        };
        let instance_buffer = Buffer::upload(
            gpu,
            // 空 TLAS 的 primitiveCount 为零，输入地址仍取自有效缓冲区。
            if records.is_empty() {
                &[0; 64]
            } else {
                instance_bytes
            },
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
        )?;
        let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default()
            .array_of_pointers(false)
            .data(vk::DeviceOrHostAddressConstKHR {
                device_address: instance_buffer.address(),
            });
        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR { instances });
        let tlas = build_acceleration_structure(
            gpu,
            vk::AccelerationStructureTypeKHR::TOP_LEVEL,
            geometry,
            records.len() as u32,
        )?;
        Ok(Self {
            tlas,
            _blas: bottom,
            vertices,
            storage,
        })
    }
}

pub struct RtPipeline {
    gpu: Rc<Gpu>,
    pub raw: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub display: vk::Pipeline,
    pub set: vk::DescriptorSet,
    descriptor_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    _sbt: Buffer,
    pub raygen: vk::StridedDeviceAddressRegionKHR,
    pub miss: vk::StridedDeviceAddressRegionKHR,
    pub hit: vk::StridedDeviceAddressRegionKHR,
}

impl RtPipeline {
    /// 为光线追踪入口创建管线和着色器绑定表，可按需启用显示转换。
    pub fn new(
        gpu: &Rc<Gpu>,
        program: &RayProgram<'_>,
        any_hit: Option<&[u8]>,
        display_program: Option<crate::DisplayProgram<'_>>,
    ) -> Result<Self> {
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
            ];
            let bindings: Vec<_> = types
                .iter()
                .enumerate()
                .filter(|(binding, _)| use_display || *binding != 2)
                .map(|(binding, &ty)| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding as u32)
                        .descriptor_type(ty)
                        .descriptor_count(1)
                        .stage_flags(match binding {
                            1 if use_display => {
                                vk::ShaderStageFlags::RAYGEN_KHR | vk::ShaderStageFlags::COMPUTE
                            }
                            4 | 6 if any_hit.is_some() => {
                                vk::ShaderStageFlags::RAYGEN_KHR | vk::ShaderStageFlags::ANY_HIT_KHR
                            }
                            2 => vk::ShaderStageFlags::COMPUTE,
                            _ => vk::ShaderStageFlags::RAYGEN_KHR,
                        })
                })
                .collect();
            let descriptor_layout = gpu.device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let descriptor_layout = scopeguard::guard(descriptor_layout, |v| {
                gpu.device.destroy_descriptor_set_layout(v, None)
            });
            let sizes = [
                vk::DescriptorPoolSize {
                    ty: types[0],
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: types[1],
                    descriptor_count: 1 + u32::from(use_display),
                },
                vk::DescriptorPoolSize {
                    ty: types[3],
                    descriptor_count: 2,
                },
                vk::DescriptorPoolSize {
                    ty: types[6],
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: types[5],
                    descriptor_count: 1,
                },
            ];
            let descriptor_pool = gpu.device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?;
            let descriptor_pool = scopeguard::guard(descriptor_pool, |v| {
                gpu.device.destroy_descriptor_pool(v, None)
            });
            let layouts = [*descriptor_layout];
            let set = gpu.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(*descriptor_pool)
                    .set_layouts(&layouts),
            )?[0];
            let layout = gpu.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts),
                None,
            )?;

            let layout = scopeguard::guard(layout, |v| gpu.device.destroy_pipeline_layout(v, None));
            let mut shaders = vec![
                (
                    program.raygen,
                    c"raygen_main",
                    vk::ShaderStageFlags::RAYGEN_KHR,
                ),
                (program.miss, c"miss_main", vk::ShaderStageFlags::MISS_KHR),
                (
                    program.closest_hit,
                    c"closest_hit_main",
                    vk::ShaderStageFlags::CLOSEST_HIT_KHR,
                ),
            ];
            if let Some(bytes) = any_hit {
                shaders.push((bytes, c"any_hit_main", vk::ShaderStageFlags::ANY_HIT_KHR));
            }
            let mut modules = scopeguard::guard(Vec::new(), |modules| {
                for module in modules {
                    gpu.device.destroy_shader_module(module, None);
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
            let settings = program.specialization;
            let entries: Vec<_> = (0..settings.len() as u32)
                .map(|id| vk::SpecializationMapEntry {
                    constant_id: id,
                    offset: id * 4,
                    size: 4,
                })
                .collect();
            let spec = vk::SpecializationInfo::default()
                .map_entries(&entries)
                .data(bytemuck::cast_slice(settings));
            stages[0] = stages[0].specialization_info(&spec);
            let unused = vk::SHADER_UNUSED_KHR;
            // group 0: raygen，1: miss，2: triangle hit group（可选 any-hit）。
            let groups = [
                vk::RayTracingShaderGroupCreateInfoKHR::default()
                    .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                    .general_shader(0)
                    .closest_hit_shader(unused)
                    .any_hit_shader(unused)
                    .intersection_shader(unused),
                vk::RayTracingShaderGroupCreateInfoKHR::default()
                    .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                    .general_shader(1)
                    .closest_hit_shader(unused)
                    .any_hit_shader(unused)
                    .intersection_shader(unused),
                vk::RayTracingShaderGroupCreateInfoKHR::default()
                    .ty(vk::RayTracingShaderGroupTypeKHR::TRIANGLES_HIT_GROUP)
                    .general_shader(unused)
                    .closest_hit_shader(2)
                    .any_hit_shader(if any_hit.is_some() { 3 } else { unused })
                    .intersection_shader(unused),
            ];
            let pipeline_result = gpu.rt.create_ray_tracing_pipelines(
                vk::DeferredOperationKHR::null(),
                vk::PipelineCache::null(),
                &[vk::RayTracingPipelineCreateInfoKHR::default()
                    .stages(&stages)
                    .groups(&groups)
                    .max_pipeline_ray_recursion_depth(1)
                    .layout(*layout)],
                None,
            );
            drop(modules);
            let raw = pipeline_result.map_err(|(partial, error)| {
                for pipeline in partial {
                    gpu.device.destroy_pipeline(pipeline, None);
                }
                error
            })?[0];
            let raw = scopeguard::guard(raw, |v| gpu.device.destroy_pipeline(v, None));

            // SBT 内容是驱动返回的 opaque group handles，不是 SPIR-V 字节。
            // record stride 对齐 handleAlignment，区域首地址对齐 baseAlignment。
            let p = gpu.rt_properties;
            let handle_size = p.shader_group_handle_size as u64;
            let stride = align_up(handle_size, p.shader_group_handle_alignment as u64);
            let spacing = align_up(stride, p.shader_group_base_alignment as u64);
            let sbt = Buffer::new(
                gpu,
                spacing * 4,
                vk::BufferUsageFlags::SHADER_BINDING_TABLE_KHR
                    | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
                true,
            )?;
            let start = align_up(sbt.address(), p.shader_group_base_alignment as u64);
            let offset = start - sbt.address();
            let handles = gpu.rt.get_ray_tracing_shader_group_handles(
                *raw,
                0,
                3,
                (handle_size * 3) as usize,
            )?;
            let mut bytes = vec![0u8; sbt.size as usize];
            for i in 0..3usize {
                let dst = (offset + i as u64 * spacing) as usize;
                let src = i * handle_size as usize;
                bytes[dst..dst + handle_size as usize]
                    .copy_from_slice(&handles[src..src + handle_size as usize]);
            }
            sbt.write(&bytes)?;
            let region = |index| vk::StridedDeviceAddressRegionKHR {
                device_address: start + index * spacing,
                stride,
                size: stride,
            };
            let display = if let Some(shader) = display_program {
                let code = ash::util::read_spv(&mut Cursor::new(shader.spirv))?;
                let module = gpu.device.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&code),
                    None,
                )?;
                let module =
                    scopeguard::guard(module, |m| gpu.device.destroy_shader_module(m, None));
                let stage = vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::COMPUTE)
                    .module(*module)
                    .name(shader.entry);
                gpu.device
                    .create_compute_pipelines(
                        vk::PipelineCache::null(),
                        &[vk::ComputePipelineCreateInfo::default()
                            .stage(stage)
                            .layout(*layout)],
                        None,
                    )
                    .map_err(|(partial, err)| {
                        for p in partial {
                            gpu.device.destroy_pipeline(p, None);
                        }
                        err
                    })?[0]
            } else {
                vk::Pipeline::null()
            };
            Ok(Self {
                gpu: gpu.clone(),
                raw: scopeguard::ScopeGuard::into_inner(raw),
                display,
                layout: scopeguard::ScopeGuard::into_inner(layout),
                set,
                descriptor_layout: scopeguard::ScopeGuard::into_inner(descriptor_layout),
                descriptor_pool: scopeguard::ScopeGuard::into_inner(descriptor_pool),
                _sbt: sbt,
                raygen: region(0),
                miss: region(1),
                hit: region(2),
            })
        }
    }

    /// 更新场景、帧图像和应用缓冲区的描述符绑定。
    pub fn bind_resources(
        &self,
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
            let buffers = [&scene.vertices, &scene.storage, params].map(|b| {
                [vk::DescriptorBufferInfo::default()
                    .buffer(b.raw)
                    .offset(0)
                    .range(b.size)]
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
            self.gpu.device.update_descriptor_sets(&writes, &[]);
            if display.is_some() {
                self.gpu.device.update_descriptor_sets(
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
            self.gpu.device.destroy_pipeline(self.display, None);
            self.gpu.device.destroy_pipeline(self.raw, None);
            self.gpu.device.destroy_pipeline_layout(self.layout, None);
            self.gpu
                .device
                .destroy_descriptor_pool(self.descriptor_pool, None);
            self.gpu
                .device
                .destroy_descriptor_set_layout(self.descriptor_layout, None);
        }
    }
}
