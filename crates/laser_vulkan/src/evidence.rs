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
                "raygenSpecialization":p.specialization,"hitConstants":rows,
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
