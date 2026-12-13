// SPDX-License-Identifier: GPL-3.0-only
//! Shader 导出、标准 ELF 函数、SPIR-V 身份及 PC 证据；不解释私有 RT liveState。
use crate::{
    Result,
    analysis::GpuWindows,
    container::{slice, u32_at},
    elf, pc,
    schema::{brief, bytes, message, messages, number},
    sha256,
};
use prost_reflect::DynamicMessage;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// 一次分析的可选 shader 诊断配置；缓冲、资源与工具路径由调用者拥有。
pub struct Options<'a> {
    /// 有限长度、由明确参考派生的 XOR 映射；None 不猜解混淆内容。
    pub mapping: Option<&'a [u8]>,
    /// 参考 blob 的 encoded hash；其自匹配不能作为独立目标验证。
    pub reference_encoded_sha256: Option<&'a str>,
    /// 冻结的原始 SPIR-V 目录，以完整 SHA-256 比较身份。
    pub expected_spv: Option<&'a Path>,
    /// 可选 CUDA CPU 工具目录。
    pub cuda_bin: Option<&'a Path>,
    /// 验证 reason profile 使用的 host 目录。
    pub host: Option<&'a Path>,
    /// 是否请求严格门控的 stall reason。
    pub pc_reasons: bool,
    /// 每个窗口导出的 PC 频次上限；0 关闭。
    pub pc_top: usize,
    /// 所有窗口累计唯一 PC/raw pair 的容量上限。
    pub max_pc_keys: usize,
    /// 是否导出内部 RT redacted ELF 具名范围。
    pub internal_rt: bool,
}
fn unpack(blob: &DynamicMessage, limit: usize) -> Result<Vec<u8>> {
    let size =
        usize::try_from(number(blob, "uncompressedSize").ok_or("shader blob size missing")?)?;
    if size > limit {
        return Err("shader blob size limit exceeded".into());
    }
    let encoded = bytes(blob, "data");
    let data = match number(blob, "compression") {
        Some(1) => encoded.to_vec(),
        Some(2) => lz4_flex::block::decompress(encoded, size)?,
        Some(3) if number(blob, "obfuscation") == Some(3) => {
            return Err(
                "v11 obfuscation after LZ4; use --shader-profiler for native attribution".into(),
            );
        }
        _ => return Err("unsupported shader compression".into()),
    };
    if data.len() != size {
        return Err("shader blob size mismatch".into());
    }
    Ok(data)
}
fn decode(raw: &[u8], blob: &DynamicMessage, mapping: Option<&[u8]>) -> Result<Vec<u8>> {
    match number(blob, "obfuscation") {
        Some(1) => Ok(raw.to_vec()),
        Some(2) => {
            let mapping =
                mapping.ok_or("OBFUSCATION_SIMPLE needs explicit known-plaintext reference")?;
            if raw.len() > mapping.len() {
                return Err("blob exceeds validated XOR mapping length".into());
            }
            Ok(raw.iter().zip(mapping).map(|(a, b)| a ^ b).collect())
        }
        _ => Err("unsupported shader obfuscation".into()),
    }
}
/// 校验标准 little-endian SPIR-V 头和每条指令边界。
pub fn validate_spirv(data: &[u8]) -> Result<()> {
    if data.len() < 20
        || !data.len().is_multiple_of(4)
        || u32_at(data, 0)? != 0x0723_0203
        || u32_at(data, 4)? >> 16 != 1
        || u32_at(data, 16)? != 0
    {
        return Err("unsupported SPIR-V header".into());
    }
    let mut cursor = 20;
    while cursor < data.len() {
        let words = (u32_at(data, cursor)? >> 16) as usize;
        if words == 0 {
            return Err("zero-word SPIR-V instruction".into());
        }
        slice(data, cursor, words * 4)?;
        cursor += words * 4;
    }
    Ok(())
}
fn blobs(trace: &DynamicMessage, device: usize) -> Result<Vec<&DynamicMessage>> {
    let device = messages(trace, "devices")
        .nth(device)
        .ok_or("reference device out of bounds")?;
    let table = message(device, "ShaderProfilerReport")
        .and_then(|m| message(m, "blobTable"))
        .ok_or("shader blob table missing")?;
    Ok(messages(table, "blobs").collect())
}
/// 从明确指定的参考 capture/blob 与其原始 SPIR-V 派生映射；长度完全一致，不循环扩展。
/// 有效 SPIR-V 结构不证明参考身份；独立目标身份仍须完整 hash 验证。
pub fn known_mapping(
    trace: &DynamicMessage,
    device: usize,
    index: usize,
    plain: &[u8],
) -> Result<Vec<u8>> {
    validate_spirv(plain)?;
    let blobs = blobs(trace, device)?;
    let blob = blobs.get(index).ok_or("reference blob out of bounds")?;
    if number(blob, "obfuscation") != Some(2) {
        return Err("reference blob must use OBFUSCATION_SIMPLE".into());
    }
    let encoded = unpack(blob, 512 * 1024 * 1024)?;
    if encoded.len() != plain.len() {
        return Err("reference SPIR-V size mismatch; cannot truncate mapping".into());
    }
    Ok(encoded.iter().zip(plain).map(|(a, b)| a ^ b).collect())
}
struct Expected {
    path: PathBuf,
    hash: String,
    bytes: usize,
}
fn expected_sources(root: Option<&Path>) -> Result<Vec<Expected>> {
    let mut found = Vec::new();
    let mut pending = root.map(|p| vec![p.to_owned()]).unwrap_or_default();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            let path = entry.path();
            if ty.is_dir() {
                pending.push(path);
            } else if ty.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("spv"))
            {
                let data = std::fs::read(&path)?;
                validate_spirv(&data)?;
                found.push(Expected {
                    path,
                    hash: sha256(&data),
                    bytes: data.len(),
                });
            }
        }
    }
    Ok(found)
}

/// 执行可选 CPU 工具，保存 stdout/stderr；超时杀死子进程，绝不加载导出的 shader。
pub fn run_tool(path: &Path, args: &[String], stem: &Path, timeout: Duration) -> Result<Value> {
    let mut stdout = stem.as_os_str().to_owned();
    stdout.push(".stdout.txt");
    let stdout = PathBuf::from(stdout);
    let mut stderr = stem.as_os_str().to_owned();
    stderr.push(".stderr.txt");
    let stderr = PathBuf::from(stderr);
    let mut child = Command::new(path)
        .args(args)
        .stdout(Stdio::from(std::fs::File::create(&stdout)?))
        .stderr(Stdio::from(std::fs::File::create(&stderr)?))
        .spawn()?;
    let deadline = Instant::now() + timeout;
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (status, false);
        }
        if Instant::now() >= deadline {
            child.kill()?;
            break (child.wait()?, true);
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    Ok(
        json!({"executable":path,"executableSha256":sha256(&std::fs::read(path)?),"arguments":args,"exitCode":status.code(),
        "success":status.success()&&!timed_out,"timedOut":timed_out,"stdout":stdout,"stderr":stderr}),
    )
}
fn export(
    blob: &DynamicMessage,
    index: usize,
    stem: &str,
    out: &Path,
    options: &Options<'_>,
) -> Result<(Vec<u8>, Value)> {
    let raw = unpack(blob, 512 * 1024 * 1024)?;
    std::fs::write(out.join(format!("{stem}.encoded.bin")), &raw)?;
    let data = decode(&raw, blob, options.mapping)?;
    let row = json!({"blob":index,"compression":number(blob,"compression"),"obfuscation":number(blob,"obfuscation"),
        "encodedSha256":sha256(&raw),"decodedSha256":sha256(&data),"bytes":data.len()});
    Ok((data, row))
}
fn index_at(m: &DynamicMessage, path: &[&str]) -> Result<usize> {
    let mut m = m;
    for name in &path[..path.len() - 1] {
        m = message(m, name).ok_or("missing shader blob reference")?;
    }
    Ok(usize::try_from(
        number(m, path[path.len() - 1]).ok_or("missing shader blob index")?,
    )?)
}

/// 导出可解码对象和原始 encoded 证据，函数及 PC 缺失独立报告，不编造零值。
pub fn analyze(
    trace: &DynamicMessage,
    windows: &GpuWindows,
    out: &Path,
    options: &Options<'_>,
) -> Result<Value> {
    let expected = expected_sources(options.expected_spv)?;
    let mut objects = Vec::new();
    let mut functions = Vec::new();
    let mut failures = Vec::new();
    let mut matches = Vec::new();
    let mut internal = Vec::new();
    for (di, device) in messages(trace, "devices").enumerate() {
        let Some(report) = message(device, "ShaderProfilerReport") else {
            continue;
        };
        let table = message(report, "blobTable").ok_or("shader blob table missing")?;
        let blobs = messages(table, "blobs").collect::<Vec<_>>();
        let Some(session) =
            message(report, "pcCountersInfo").and_then(|m| message(m, "pcSamplingSession"))
        else {
            continue;
        };
        for (mi, module) in messages(session, "modules").enumerate() {
            for kind in [
                "graphicsAPIModule",
                "rtCoreUserCubin",
                "rtCoreInternalRedactedCubin",
            ] {
                if kind == "rtCoreInternalRedactedCubin" && !options.internal_rt {
                    continue;
                }
                let Some(m) = message(module, kind) else {
                    continue;
                };
                let result = (|| -> Result<()> {
                    let index = if kind == "graphicsAPIModule" {
                        index_at(m, &["bytecode", "idx"])?
                    } else {
                        index_at(m, &["cubin", "ref", "idx"])?
                    };
                    let blob = blobs.get(index).ok_or("shader blob index out of bounds")?;
                    let stem = format!("device-{di}-module-{mi}-blob-{index}");
                    let (data, mut row) = export(blob, index, &stem, out, options)?;
                    row["device"] = json!(di);
                    row["module"] = json!(mi);
                    row["kind"] = json!(kind);
                    row["capturedModuleMetadata"] = brief(module);
                    let suffix = if kind == "graphicsAPIModule" {
                        validate_spirv(&data)?;
                        let digest = sha256(&data);
                        let sources = expected
                            .iter()
                            .filter(|s| s.hash == digest)
                            .map(|s| s.path.clone())
                            .collect::<Vec<_>>();
                        let circular = row["encodedSha256"].as_str()
                            == options.reference_encoded_sha256
                            && options.reference_encoded_sha256.is_some();
                        let identity = if sources.is_empty() {
                            "unverified"
                        } else if circular {
                            "referenceDerivedSelfMatch/notIndependent"
                        } else {
                            "independentFullShaMatch"
                        };
                        row["exactSourceMatches"] = json!(sources);
                        row["identityEvidence"] = json!(identity);
                        if !sources.is_empty() {
                            matches.push(json!({"device":di,"module":mi,"blob":index,"obfuscation":number(blob,"obfuscation"),"sha256":digest,"sources":sources,"identityEvidence":identity,"bytes":data.len()}));
                        }
                        ".spv"
                    } else {
                        let redacted = kind == "rtCoreInternalRedactedCubin";
                        let (symbols, normalized) = elf::functions(&data, redacted)?;
                        row["symbols"] = json!(symbols);
                        for mut f in symbols {
                            f["device"] = json!(di);
                            f["module"] = json!(mi);
                            f["kind"] = json!(kind);
                            if redacted {
                                internal.push(f);
                            } else {
                                functions.push(f);
                            }
                        }
                        if let Some(normalized) = normalized {
                            let path = out.join(format!("{stem}.normalized.cubin"));
                            std::fs::write(&path, &normalized)?;
                            row["normalizedSha256"] = json!(sha256(&normalized));
                            if let Some(bin) = options.cuda_bin {
                                row["disassembly"] = run_tool(
                                    &bin.join("nvdisasm.exe"),
                                    &[
                                        "-c".into(),
                                        "-gi".into(),
                                        path.to_string_lossy().into_owned(),
                                    ],
                                    &out.join(format!("{stem}.sass")),
                                    Duration::from_secs(120),
                                )?;
                                row["resources"] = run_tool(
                                    &bin.join("cuobjdump.exe"),
                                    &[
                                        "--dump-resource-usage".into(),
                                        path.to_string_lossy().into_owned(),
                                    ],
                                    &out.join(format!("{stem}.resources")),
                                    Duration::from_secs(120),
                                )?;
                            }
                        }
                        ".cubin"
                    };
                    let path = format!("{stem}{suffix}");
                    std::fs::write(out.join(&path), data)?;
                    row["path"] = json!(path);
                    objects.push(row);
                    Ok(())
                })();
                if let Err(e) = result {
                    let mut row =
                        json!({"device":di,"module":mi,"kind":kind,"reason":e.to_string()});
                    // 只给出候选尺寸，不能把同长度误当成已验证的 SPIR-V 身份。
                    let index = if kind == "graphicsAPIModule" {
                        index_at(m, &["bytecode", "idx"])
                    } else {
                        index_at(m, &["cubin", "ref", "idx"])
                    };
                    if let Ok(index) = index {
                        row["blob"] = json!(index);
                        if let Some(blob) = blobs.get(index)
                            && let Ok(data) = unpack(blob, 512 * 1024 * 1024)
                        {
                            row["bytes"] = json!(data.len());
                            if kind == "graphicsAPIModule" {
                                row["sameSizeSpirvCandidates"] = json!(
                                    expected
                                        .iter()
                                        .filter(|s| s.bytes == data.len())
                                        .map(|s| &s.path)
                                        .collect::<Vec<_>>()
                                );
                            }
                        }
                    }
                    failures.push(row);
                }
            }
        }
        for (ci, code) in messages(session, "codeBlocks").enumerate() {
            let Some(shader) = message(code, "shaderInstance") else {
                continue;
            };
            let Some(range) = message(shader, "vaRange") else {
                continue;
            };
            functions.push(json!({"device":di,"codeBlock":ci,"kind":"standardShaderInstance","gpuVA":number(range,"address"),"bytes":number(range,"size"),
                "symbol":null,"capturedMetadata":message(shader,"commonProgramMeta").map(brief),"capturedShaderMetadata":brief(shader),"shaderType":brief(shader)["type"],"functionGroups":brief(shader)["functionGroupIndices"]}));
            for (kind, path, suffix) in [
                (
                    "standardShaderInstructions",
                    vec!["instructions", "idx"],
                    "bin",
                ),
                (
                    "standardShaderDebugElf",
                    vec!["debugInfo", "ref", "idx"],
                    "cubin",
                ),
            ] {
                if kind == "standardShaderDebugElf" && message(shader, "debugInfo").is_none() {
                    continue;
                }
                let result = (|| -> Result<()> {
                    let index = index_at(shader, &path)?;
                    let blob = blobs.get(index).ok_or("shader blob index out of bounds")?;
                    let stem = format!("device-{di}-code-{ci}-{kind}");
                    let (data, mut row) = export(blob, index, &stem, out, options)?;
                    let name = format!("{stem}.{suffix}");
                    std::fs::write(out.join(&name), &data)?;
                    row["device"] = json!(di);
                    row["codeBlock"] = json!(ci);
                    row["kind"] = json!(kind);
                    row["path"] = json!(name);
                    if kind == "standardShaderDebugElf" {
                        let (symbols, _) = elf::functions(&data, false)?;
                        row["symbols"] = json!(symbols);
                        if let Some(bin) = options.cuda_bin {
                            row["disassembly"] = run_tool(
                                &bin.join("nvdisasm.exe"),
                                &[
                                    "-c".into(),
                                    "-gi".into(),
                                    out.join(&name).to_string_lossy().into_owned(),
                                ],
                                &out.join(format!("{stem}.sass")),
                                Duration::from_secs(120),
                            )?;
                        }
                    }
                    objects.push(row);
                    Ok(())
                })();
                if let Err(e) = result {
                    failures.push(
                        json!({"device":di,"codeBlock":ci,"kind":kind,"reason":e.to_string()}),
                    );
                }
            }
        }
    }
    let profile = pc::reason_profile(trace, options.host, options.pc_reasons);
    let (pc_windows, pc_error) = match pc::samples(
        trace,
        &functions,
        windows,
        options.pc_top,
        options.max_pc_keys,
        &profile,
    ) {
        Ok(p) => (p, None),
        Err(e) => (vec![], Some(e.to_string())),
    };
    // redacted 别名可来自多个模块，按地址与长度合并；不能与 user CUBIN 的范围重复计数。
    internal.sort_by_key(|v| (v["gpuVA"].as_u64(), v["bytes"].as_u64()));
    internal.dedup_by(|a, b| {
        a["gpuVA"] == b["gpuVA"] && a["bytes"] == b["bytes"] && a["symbol"] == b["symbol"]
    });
    let (internal_windows, internal_error) = if options.internal_rt && !internal.is_empty() {
        match pc::samples(
            trace,
            &internal,
            windows,
            options.pc_top,
            options.max_pc_keys,
            &profile,
        ) {
            Ok(p) => (p, None),
            Err(e) => (vec![], Some(e.to_string())),
        }
    } else {
        (vec![], None)
    };
    let validated_prefix = matches
        .iter()
        .filter(|m| m["identityEvidence"] == "independentFullShaMatch" && m["obfuscation"] == 2)
        .filter_map(|m| m["bytes"].as_u64())
        .max();
    let partial = !failures.is_empty()
        || pc_error.is_some()
        || (options.mapping.is_some() && validated_prefix.is_none())
        || (options.pc_reasons && profile["status"] != "decoded")
        || pc_windows.iter().any(|w| {
            w["pcHistogram"]["status"] == "unavailable" || w["pcReasons"]["status"] == "partial"
        })
        || objects.iter().any(|o| {
            ["disassembly", "resources"]
                .iter()
                .any(|k| o.get(*k).is_some_and(|v| v["success"] != true))
        });
    Ok(
        json!({"status":if partial{"partial"}else{"decoded"},"objects":objects,"functions":functions,"sourceMatches":matches,
        "unavailableObjects":failures,"pcWindows":pc_windows,"pcAttributionUnavailableReason":pc_error,"pcReasonProfile":profile,"xorMappingIndependentlyValidatedPrefixBytes":validated_prefix,
        "internalRt":{"ranges":internal,"pcWindows":internal_windows,"unavailableReason":internal_error},
        "limitations":["PC sample shares are not elapsed time, invocations or dynamic instruction shares.","Unmapped PCs cannot all be attributed to traversal.","Register metadata is not peak live state; zero CUDA LOCAL/STACK does not prove no RT spill/continuation stack.","Redacted RT symbols contain names/ranges, no code or resource information.","Full SPIR-V SHA match does not prove actual specialization, push constants, SPP or bounce budget."]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_spirv_and_zero_length_instructions_are_rejected() {
        let mut spv = [0x0723_0203u32, 0x0001_0600, 0, 1, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        assert!(validate_spirv(&spv).is_ok());
        spv.extend(0u32.to_le_bytes());
        assert!(validate_spirv(&spv).is_err());
        spv[20..24].copy_from_slice(&(2u32 << 16).to_le_bytes());
        assert!(validate_spirv(&spv).is_err());
    }
}
