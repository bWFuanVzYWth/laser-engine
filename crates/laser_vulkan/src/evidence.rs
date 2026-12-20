//! 显式设置 LASER_SHADER_EVIDENCE_DIR 时冻结实际传入驱动的程序与逐次提交参数。
use crate::{RayProgramVariants, Result, gpu::Gpu};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) struct Evidence {
    frames: File,
    sequence: u64,
}

fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")
}

fn shader(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<Value> {
    let file = format!("{name}.spv");
    fs::write(dir.join(&file), bytes)?;
    let hash: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(json!({"file":file,"bytes":bytes.len(),"sha256":hash}))
}

impl Evidence {
    pub(crate) fn new(
        gpu: &Gpu,
        variants: &RayProgramVariants<'_>,
        any_hit: Option<&[u8]>,
        pipelines: Value,
    ) -> Result<Option<Self>> {
        let Some(root) = std::env::var_os("LASER_SHADER_EVIDENCE_DIR") else {
            return Ok(None);
        };
        fs::create_dir_all(&root)?;
        let mut index = 0u64;
        let dir = loop {
            let dir = Path::new(&root).join(format!("pipeline-{}-{index:04}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => break dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => index += 1,
                Err(e) => return Err(e.into()),
            }
        };
        let p = &variants.program;
        let mut stages = json!({
            "raygen":shader(&dir,"raygen_main",p.raygen)?,
            "miss":shader(&dir,"miss_main",p.miss)?,
        "closestHit":shader(&dir,"closest_hit_main",p.closest_hit)?,
        });
        if let Some(bytes) = any_hit {
            stages["anyHit"] = shader(&dir, "any_hit_main", bytes)?;
        }
        for (i, callable) in p.callables.iter().enumerate() {
            let mut entry = shader(&dir, &format!("callable_{i}"), callable.spirv)?;
            entry["entry"] = json!(callable.entry.to_string_lossy());
            stages[format!("callable_{i}")] = entry;
        }
        if let Some(bytes) = variants.single {
            stages["singleRaygen"] = shader(&dir, "single", bytes)?;
        }
        for (i, bytes) in variants.following.iter().enumerate() {
            stages[format!("followingRaygen{i}")] = shader(&dir, &format!("following_{i}"), bytes)?;
        }
        if let Some(guides) = variants.guides {
            for (name, bytes) in ["raygen", "miss", "closest"].into_iter().zip(guides) {
                stages[format!("guides_{name}")] = shader(&dir, &format!("guides_{name}"), bytes)?;
            }
        }
        if let Some((_, bytes, _)) = variants.compute_before {
            stages["computeBefore"] = shader(&dir, "compute_before", bytes)?;
        }
        let props = unsafe { gpu.instance.get_physical_device_properties(gpu.physical) };
        let device_name =
            unsafe { std::ffi::CStr::from_ptr(props.device_name.as_ptr()) }.to_string_lossy();
        let rows: Vec<_> = variants.hit_constants.clone().collect();
        write_json(
            &dir.join("pipeline.json"),
            &json!({
                "formatVersion":1,"processId":std::process::id(),"executable":std::env::current_exe()?,
                "revision":std::env::var("LASER_CAPTURE_REVISION").ok(),"device":device_name,
                "driverVersionRaw":props.driver_version,"apiVersionRaw":props.api_version,
                "pipelines":pipelines,"stages":stages,"debugInfo":p.debug_info,
                "raygenSpecialization":p.specialization,"indexedRaygenPasses":variants.indexed_passes,
                "rayBands":variants.bands.as_ref().map(|b| json!({
                    "maxPixels":b.max_pixels,"stride":b.stride,"scales":b.scales.as_ref()
                })),
                "hitConstants":rows,
                "anyHitConstantPrefix":variants.any_hit_constants,
                "computeBefore":variants.compute_before.map(|(i,_,group)|json!({"index":i,"group":group})),
                "frameFormat":"JSONL; submitSequence starts at zero; uniformU32LE contains raw binding-5 words; timeUnixNs is host wall clock, not GPU Ptimer",
                "overhead":"evidence mode writes host files per submission; use a separate timing-only capture to assess observer overhead"
            }),
        )?;
        Ok(Some(Self {
            frames: File::create(dir.join("frames.jsonl"))?,
            sequence: 0,
        }))
    }

    pub(crate) fn frame(&mut self, extent: [u32; 2], uniforms: &[u8]) -> Result<()> {
        let words: Vec<_> = uniforms
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect();
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(std::io::Error::other)?;
        serde_json::to_writer(
            &mut self.frames,
            &json!({"submitSequence":self.sequence,
            "timeUnixNs":time.as_nanos().to_string(),"extent":extent,"uniformBytes":uniforms.len(),
            "uniformU32LE":words}),
        )
        .map_err(std::io::Error::other)?;
        self.frames.write_all(b"\n")?;
        self.sequence += 1;
        Ok(())
    }
}

/// 保留驱动统计的原名、描述与单位，不把寄存器分配或源码结构大小当作 spill 计数。
pub(crate) fn compiler_statistics(gpu: &Gpu, pipeline: ash::vk::Pipeline) -> Result<Value> {
    use ash::{khr, vk};
    use std::ffi::CStr;
    if !gpu.executable_statistics {
        return Ok(Value::Null);
    }
    let api = khr::pipeline_executable_properties::Device::new(&gpu.instance, &gpu.device);
    let properties = unsafe {
        api.get_pipeline_executable_properties(&vk::PipelineInfoKHR::default().pipeline(pipeline))?
    };
    let mut result = Vec::new();
    for (index, p) in properties.into_iter().enumerate() {
        let info = vk::PipelineExecutableInfoKHR::default()
            .pipeline(pipeline)
            .executable_index(index as u32);
        let stats = unsafe { api.get_pipeline_executable_statistics(&info)? };
        let mut values = Vec::new();
        for s in stats {
            let value = unsafe {
                match s.format {
                    vk::PipelineExecutableStatisticFormatKHR::BOOL32 => json!(s.value.b32 != 0),
                    vk::PipelineExecutableStatisticFormatKHR::INT64 => json!(s.value.i64),
                    vk::PipelineExecutableStatisticFormatKHR::UINT64 => json!(s.value.u64),
                    vk::PipelineExecutableStatisticFormatKHR::FLOAT64 => json!(s.value.f64),
                    _ => Value::Null,
                }
            };
            values.push(json!({"name":unsafe{CStr::from_ptr(s.name.as_ptr())}.to_string_lossy(),"description":unsafe{CStr::from_ptr(s.description.as_ptr())}.to_string_lossy(),"value":value}));
        }
        result.push(json!({"index":index,"name":unsafe{CStr::from_ptr(p.name.as_ptr())}.to_string_lossy(),"description":unsafe{CStr::from_ptr(p.description.as_ptr())}.to_string_lossy(),"stages":p.stages.as_raw(),"subgroupSize":p.subgroup_size,"statistics":values}));
    }
    Ok(json!(result))
}

/// Vulkan 返回的各 shader group 栈需求（字节），不是 CUDA local memory 或某个调用点的 live state。
pub(crate) fn group_stack_sizes(
    gpu: &Gpu,
    pipeline: ash::vk::Pipeline,
    hits: u32,
    any_hit: bool,
    callables: usize,
) -> Value {
    use ash::vk;
    // 栈查询只要求 RT 管线，不依赖 executable-properties；借用的游戏设备同样可记录。
    if std::env::var_os("LASER_SHADER_EVIDENCE_DIR").is_none() {
        return Value::Null;
    }
    let stack = |group, shader| unsafe {
        gpu.rt
            .get_ray_tracing_shader_group_stack_size(pipeline, group, shader)
    };
    json!({"raygen":stack(0,vk::ShaderGroupShaderKHR::GENERAL),
        "miss":stack(1,vk::ShaderGroupShaderKHR::GENERAL),
        "callable":(0..callables).map(|i|stack(2+hits+i as u32,vk::ShaderGroupShaderKHR::GENERAL)).collect::<Vec<_>>(),
        "closestHit":(0..hits).map(|i|stack(i+2,vk::ShaderGroupShaderKHR::CLOSEST_HIT)).collect::<Vec<_>>(),
        "anyHit":any_hit.then(||(0..hits).map(|i|stack(i+2,vk::ShaderGroupShaderKHR::ANY_HIT)).collect::<Vec<_>>())})
}
