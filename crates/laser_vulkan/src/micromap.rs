//! VK_EXT_opacity_micromap 的 GPU 资源。每代一次烘焙，多个 BLAS 共用一张目录。
//! <https://docs.vulkan.org/refpages/latest/refpages/source/VkAccelerationStructureTrianglesOpacityMicromapEXT.html>

use crate::{
    Error, Result,
    gpu::{Buffer, Gpu, align_up},
};
use ash::{ext::opacity_micromap, vk};

/// 一个三角形的微三角覆盖数据，按 Vulkan bird 顺序、低位在先排列。
pub struct OpacityMap<'a> {
    pub level: u16,
    pub four_state: bool,
    pub data: &'a [u8],
}

/// 独占设备对象与存储。目录记录每张图的类别，以便按 BLAS 中实际引用次数计数。
pub(crate) struct Maps {
    api: opacity_micromap::Device,
    pub(crate) raw: vk::MicromapEXT,
    pub(crate) discardable: bool,
    _storage: Buffer,
    classes: Vec<usize>,
    usage: Vec<vk::MicromapUsageEXT>,
}

impl Drop for Maps {
    fn drop(&mut self) {
        unsafe {
            (self.api.fp().destroy_micromap_ext)(self.api.device(), self.raw, std::ptr::null())
        }
    }
}

/// 每份构建输入的首地址必须对齐到 256 字节，独立于设备给缓冲区的默认对齐。
fn upload_input(gpu: &Gpu, bytes: &[u8]) -> Result<(Buffer, vk::DeviceOrHostAddressConstKHR)> {
    let usage = vk::BufferUsageFlags::MICROMAP_BUILD_INPUT_READ_ONLY_EXT
        | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS;
    let mut buffer = Buffer::new(gpu, bytes.len() as u64 + 255, usage, true)?;
    let base = buffer.address();
    let aligned = align_up(base, 256);
    buffer.write_at(aligned - base, bytes)?;
    Ok((
        buffer,
        vk::DeviceOrHostAddressConstKHR {
            device_address: aligned,
        },
    ))
}

impl Maps {
    pub(crate) fn build(gpu: &Gpu, maps: &[OpacityMap<'_>]) -> Result<Option<Self>> {
        let limits = gpu
            .micromap_limits
            .ok_or(Error::InvalidInput("OMM pipeline is disabled"))?;
        if maps.is_empty() {
            return Ok(None);
        }
        if maps.len() > (u32::MAX - 3) as usize {
            return Err(Error::InvalidInput("too many opacity maps"));
        }
        let mut bytes = Vec::new();
        let mut directory = Vec::with_capacity(maps.len() * 8);
        let mut classes = Vec::with_capacity(maps.len());
        let mut usage = Vec::<vk::MicromapUsageEXT>::new();
        for map in maps {
            let level = u32::from(map.level);
            let bits = 1usize.checked_shl(2 * level + u32::from(map.four_state));
            if level > limits[usize::from(map.four_state)]
                || bits.map(|v| v.div_ceil(8)) != Some(map.data.len())
            {
                return Err(Error::InvalidInput("unsupported opacity map level or size"));
            }
            let format = if map.four_state {
                vk::OpacityMicromapFormatEXT::TYPE_4_STATE
            } else {
                vk::OpacityMicromapFormatEXT::TYPE_2_STATE
            }
            .as_raw() as u32;
            let class = usage
                .iter()
                .position(|c| c.subdivision_level == level && c.format == format)
                .unwrap_or_else(|| {
                    usage.push(vk::MicromapUsageEXT {
                        count: 0,
                        subdivision_level: level,
                        format,
                    });
                    usage.len() - 1
                });
            usage[class].count += 1;
            classes.push(class);
            let offset = u32::try_from(bytes.len())
                .map_err(|_| Error::InvalidInput("OMM data exceeds 4 GiB"))?;
            bytes.extend_from_slice(map.data);
            directory.extend_from_slice(&offset.to_ne_bytes());
            directory.extend_from_slice(&map.level.to_ne_bytes());
            directory.extend_from_slice(&(format as u16).to_ne_bytes());
        }
        let (_bytes, data) = upload_input(gpu, &bytes)?;
        let (_directory, triangles) = upload_input(gpu, &directory)?;
        let api = opacity_micromap::Device::new(&gpu.instance, &gpu.device);
        let mut build = vk::MicromapBuildInfoEXT::default()
            .ty(vk::MicromapTypeEXT::OPACITY_MICROMAP)
            .flags(vk::BuildMicromapFlagsEXT::PREFER_FAST_TRACE)
            .mode(vk::BuildMicromapModeEXT::BUILD)
            .usage_counts(&usage)
            .data(data)
            .triangle_array(triangles)
            .triangle_array_stride(8);
        let mut sizes = vk::MicromapBuildSizesInfoEXT::default();
        unsafe {
            (api.fp().get_micromap_build_sizes_ext)(
                api.device(),
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                &build,
                &mut sizes,
            );
        }
        let storage = Buffer::new(
            gpu,
            sizes.micromap_size,
            vk::BufferUsageFlags::MICROMAP_STORAGE_EXT,
            false,
        )?;
        let scratch = Buffer::new(
            gpu,
            sizes.build_scratch_size + gpu.scratch_alignment,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            false,
        )?;
        let create = vk::MicromapCreateInfoEXT::default()
            .buffer(storage.raw)
            .size(sizes.micromap_size)
            .ty(vk::MicromapTypeEXT::OPACITY_MICROMAP);
        let mut raw = vk::MicromapEXT::null();
        unsafe {
            (api.fp().create_micromap_ext)(api.device(), &create, std::ptr::null(), &mut raw)
                .result()?;
        }
        // 闭包执行期间 usage 仍被 build 借用，最后再移入所有者。
        let mut maps = Self {
            api,
            raw,
            _storage: storage,
            classes,
            discardable: sizes.discardable != 0,
            usage: Vec::new(),
        };
        build = build
            .dst_micromap(raw)
            .scratch_data(vk::DeviceOrHostAddressKHR {
                device_address: align_up(scratch.address(), gpu.scratch_alignment),
            });
        gpu.immediate(|cmd| unsafe {
            (maps.api.fp().cmd_build_micromaps_ext)(cmd, 1, &build);
            // ALL_COMMANDS 包含 EXT 的 64 位 micromap build stage，兼容 Vulkan 1.2 提交接口。
            gpu.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                    .dst_access_mask(vk::AccessFlags::MEMORY_READ)],
                &[],
                &[],
            );
        })?;
        maps.usage = usage;
        Ok(Some(maps))
    }
}

pub(crate) struct Binding {
    indices: Buffer,
    usage: Vec<vk::MicromapUsageEXT>,
    pub(crate) map: vk::MicromapEXT,
}
impl Binding {
    pub(crate) fn new(
        gpu: &Gpu,
        maps: Option<&Maps>,
        indices: &[u32],
        quads: usize,
    ) -> Result<Self> {
        if gpu.micromap_limits.is_none()
            || indices.is_empty()
            || indices.len() > u32::MAX as usize
            || Some(indices.len()) != quads.checked_mul(2)
        {
            return Err(Error::InvalidInput(
                "invalid opacity index count or pipeline",
            ));
        }
        let mut usage = maps.map_or_else(Vec::new, |m| m.usage.clone());
        for c in &mut usage {
            c.count = 0;
        }
        for &index in indices {
            if index >= (-4i32) as u32 {
                continue;
            }
            let class = maps
                .and_then(|m| m.classes.get(index as usize))
                .ok_or(Error::InvalidInput("opacity map index out of bounds"))?;
            usage[*class].count += 1;
        }
        usage.retain(|c| c.count != 0);
        let map = if usage.is_empty() {
            vk::MicromapEXT::null()
        } else {
            maps.unwrap().raw
        };
        let indices = Buffer::host_input(
            gpu,
            bytemuck::cast_slice(indices),
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
        )?;
        Ok(Self {
            indices,
            usage,
            map,
        })
    }

    pub(crate) fn geometry(&self) -> vk::AccelerationStructureTrianglesOpacityMicromapEXT<'_> {
        let mut info = vk::AccelerationStructureTrianglesOpacityMicromapEXT::default()
            .index_type(vk::IndexType::UINT32)
            .index_buffer(vk::DeviceOrHostAddressConstKHR {
                device_address: self.indices.address(),
            })
            .index_stride(4)
            .micromap(self.map);
        if !self.usage.is_empty() {
            info = info.usage_counts(&self.usage);
        }
        info
    }
}
