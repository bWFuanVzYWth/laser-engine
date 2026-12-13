// SPDX-License-Identifier: GPL-3.0-only
//! Rust WRPV v10/v11 离线分析 CLI。
mod profiler;
use clap::Parser;
use nsight_trace::{
    Result,
    analysis::{self, DEFAULT_METRICS, GpuWindows},
    container,
    correlation::{self, SourcePair},
    nvperf, schema, sha256, shaders, write_json,
};
use prost_reflect::{DynamicMessage, Value as Proto};
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Parser)]
#[command(
    version,
    about = "CPU-only offline analysis of reviewed Nsight WRPV v10/v11 traces"
)]
struct Args {
    trace: Option<PathBuf>,
    /// 从已有 shader 证据重新生成源码关联，输出仍须为新目录。
    #[arg(long, conflicts_with = "trace", requires = "spirv_dis")]
    source_input: Option<PathBuf>,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    nsight_host: Option<PathBuf>,
    #[arg(long)]
    schema_dir: Option<PathBuf>,
    #[arg(long)]
    metadata_only: bool,
    #[arg(long)]
    metric: Vec<String>,
    #[arg(long)]
    expected_spv_dir: Option<PathBuf>,
    #[arg(long,requires_all=["xor_reference_spv","xor_reference_blob"])]
    xor_reference_trace: Option<PathBuf>,
    #[arg(long,requires_all=["xor_reference_trace","xor_reference_blob"])]
    xor_reference_spv: Option<PathBuf>,
    #[arg(long,requires_all=["xor_reference_trace","xor_reference_spv"])]
    xor_reference_blob: Option<usize>,
    #[arg(long, default_value_t = 0)]
    xor_reference_device: usize,
    #[arg(long)]
    cuda_bin: Option<PathBuf>,
    #[arg(long, requires = "source_pair")]
    spirv_dis: Option<PathBuf>,
    #[arg(long, requires = "spirv_dis")]
    source_pair: Vec<SourcePair>,
    #[arg(long, default_value_t = 1024)]
    max_chunk_mib: usize,
    #[arg(long, default_value_t = 2048)]
    max_total_mib: usize,
    #[arg(long, default_value_t = 0)]
    pc_top: usize,
    #[arg(long, requires = "nsight_host")]
    pc_reasons: bool,
    /// 用指定 host 下的 ngfx-mcp.exe 查询单设备捕获的着色器归因和跨调用活跃状态。
    #[arg(long, requires = "nsight_host", conflicts_with_all = ["metadata_only", "source_input"])]
    shader_profiler: bool,
    #[arg(long)]
    internal_rt: bool,
    #[arg(long, default_value_t = 1_000_000)]
    max_pc_keys: usize,
    #[arg(long, num_args = 2, hide = true)]
    counter_worker: Vec<PathBuf>,
}
fn field<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a Proto> {
    m.fields()
        .find_map(|(f, v)| (f.name() == name).then_some(v))
}
fn list<'a>(m: &'a DynamicMessage, name: &str) -> impl Iterator<Item = &'a DynamicMessage> {
    let values = match field(m, name) {
        Some(Proto::List(v)) => v.as_slice(),
        _ => &[],
    };
    values.iter().filter_map(|v| match v {
        Proto::Message(m) => Some(m),
        _ => None,
    })
}
fn text<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a str> {
    match field(m, name)? {
        Proto::String(v) => Some(v),
        _ => None,
    }
}
fn metadata(trace: &DynamicMessage) -> Value {
    json!(list(trace,"InfoTables").map(|table|json!({"name":text(table,"TableName"),"entries":list(table,"TableEntries").map(|entry|json!({"name":text(entry,"Name"),"value":text(entry,"Value")})).collect::<Vec<_>>()})).collect::<Vec<_>>())
}
fn evidence(path: &Path) -> Result<Value> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let path = std::fs::canonicalize(path)?;
    let mut file = std::fs::File::open(&path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        bytes += n as u64;
    }
    let hash = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok(json!({"path":path,"bytes":bytes,"sha256":hash}))
}
fn worker(host: &Path, out: &Path) -> Result<()> {
    let request: Value = serde_json::from_slice(&std::fs::read(out.join("counter-request.json"))?)?;
    let windows: GpuWindows = serde_json::from_value(request["windows"].clone())?;
    let names: Vec<String> = serde_json::from_value(request["metrics"].clone())?;
    let result = nvperf::evaluate(host, &out.join("chunks/chunk-1.bin"), &windows, &names, out);
    match result {
        Ok(value) => write_json(&out.join("counters.json"), &value),
        Err(e) => {
            write_json(
                &out.join("counters.json"),
                &json!({"status":"unavailable","reason":e.to_string()}),
            )?;
            Err(e)
        }
    }
}
fn report(summary: &Value, counters: &Value, shaders: &Value, out: &Path) -> Result<()> {
    let mut md = format!(
        "# GPU Trace 离线报告\n\n状态：`{}`。输入 SHA-256：`{}`。\n\n",
        summary["status"].as_str().unwrap_or("failed"),
        summary["provenance"]["input"]["sha256"]
            .as_str()
            .unwrap_or("unknown")
    );
    md.push_str("输入在分析前后核对 hash；只解析 CPU 数据。完整证据见 `summary.json`、`gpu-windows.json`、`counters.json`、`shaders.json`。\n\n");
    if summary["shaderProfiler"]["status"] == "decoded" {
        md.push_str(&std::fs::read_to_string(out.join("shader-profiler.md"))?);
    } else if let Some(reason) = summary["shaderProfiler"]["reason"].as_str() {
        writeln!(md, "Shader Profiler unavailable: {reason}")?;
    }
    md.push_str("\n## GPU 时间\n\n| 窗口 | 调用 | ms | counter 覆盖率 |\n|---|---|---:|---:|\n");
    if let Some(windows) = summary.get("gpuWindows") {
        for group in ["frames", "dispatches"] {
            if let Some(rows) = windows[group].as_array() {
                for w in rows {
                    let id = w["id"].as_str().unwrap_or("?");
                    let outside = group == "dispatches"
                        && windows["frames"].as_array().is_some_and(|f| !f.is_empty())
                        && w["containedFrameIds"].as_array().is_some_and(Vec::is_empty);
                    let label = if outside {
                        " (未完整落入捕获帧)"
                    } else {
                        ""
                    };
                    let duration = w["durationNs"]
                        .as_f64()
                        .map(|n| format!("{:.6}", n / 1e6))
                        .unwrap_or_else(|| "unknown".into());
                    let coverage = counters["windows"]
                        .as_array()
                        .and_then(|v| v.iter().find(|r| r["windowId"] == id))
                        .and_then(|r| r["coverage"].as_f64());
                    writeln!(
                        md,
                        "| {id}{label} | {} | {duration} | {} |",
                        w["function"].as_str().unwrap_or("frame"),
                        coverage
                            .map(|v| format!("{v:.6}"))
                            .unwrap_or_else(|| "unknown".into())
                    )?;
                }
            }
        }
    }
    md.push_str("\nGPU 调用时间是 timestamp 墙钟，不能把并发或相邻帧窗口相加。按捕获帧统计时只纳入完整落在该帧的调用。\n\n## Counter\n\n");
    if let Some(windows) = counters["windows"].as_array() {
        for w in windows
            .iter()
            .filter(|w| w["coveredNs"].as_u64().is_some_and(|n| n > 0))
        {
            writeln!(
                md,
                "### `{}`\n\n| 指标 | 时间加权均值 | 分摊 sum |\n|---|---:|---:|",
                w["windowId"].as_str().unwrap_or("?")
            )?;
            if let Some(metrics) = w["metrics"].as_object() {
                for (name, m) in metrics {
                    writeln!(
                        md,
                        "| {name} | {} | {} |",
                        m["durationWeightedMean"], m["overlapProratedSum"]
                    )?;
                }
            }
            writeln!(md, "\nSIMT 成对计数：`{}`。\n", w["derivedSimtActivity"])?;
        }
    }
    md.push_str("\n缺失值是 null，不能解释为零。周期计数器的百分比按重叠时间加权，count 只在采样区间内均匀假设下分摊。PCIe 包含 profiler 采集流量。\n\n## PC 样本与 no_instructions\n\n");
    if let Some(windows) = shaders["pcWindows"].as_array() {
        for w in windows
            .iter()
            .filter(|w| w["totalSamples"].as_u64().is_some_and(|n| n > 0))
        {
            let total = w["totalSamples"].as_u64().unwrap_or(0);
            writeln!(
                md,
                "### `{}`\n\n总样本 {total}，未映射 {}。\n\n| 原始 reason | 指标 | 样本 | 样本比例 |\n|---:|---|---:|---:|",
                w["windowId"].as_str().unwrap_or("?"),
                w["unmappedSamples"]
            )?;
            if let Some(reasons) = w["pcReasons"]["counts"].as_array() {
                for r in reasons {
                    let n = r["samples"].as_u64().unwrap_or(0);
                    writeln!(
                        md,
                        "| {} | {} | {n} | {:.3}% |",
                        r["rawReasonCode"],
                        r["metric"].as_str().unwrap_or("unknown"),
                        100. * n as f64 / total as f64
                    )?;
                }
            }
            md.push_str("\nPC 样本不是耗时比例；no_instructions 是取指不可用的采样状态，不能单凭它证明 I-cache miss 或归因到某个高级函数。\n\n");
        }
    }
    writeln!(
        md,
        "\n## 限制\n\n未解码对象数量：{}。缺少已知原始 SPIR-V 时不猜 XOR 映射；不能由 shader 名称推断实际 SPP、深度、specialization 或 push constants。\n",
        shaders["unavailableObjects"].as_array().map_or(0, Vec::len)
    )?;
    std::fs::write(out.join("report.md"), md)?;
    Ok(())
}
fn run(args: &Args) -> Result<i32> {
    let trace_path = std::fs::canonicalize(args.trace.as_deref().ok_or("trace is required")?)?;
    let out = std::path::absolute(args.out.as_deref().ok_or("--out is required")?)?;
    if args.max_chunk_mib == 0 || args.max_total_mib == 0 || args.max_pc_keys == 0 {
        return Err("capacity limits must be positive".into());
    }
    if out == trace_path || out.starts_with(&trace_path) {
        return Err("output overlaps input trace".into());
    }
    if out.exists() && (!out.is_dir() || std::fs::read_dir(&out)?.next().is_some()) {
        return Err("--out must be new or empty; existing evidence is never overwritten".into());
    }
    std::fs::create_dir_all(&out)?;
    let mut summary = json!({"toolVersion":env!("CARGO_PKG_VERSION"),"outputSchemaVersion":1,"status":"partial","provenance":{"input":evidence(&trace_path)?},"errors":[],"unknown":{"spp":null,"bounceBudget":null,"seed":null,"actualSpecializations":null,"rtContinuationStackBytes":null,"dynamicSpillBytes":null}});
    let mut counters = json!({"status":"unavailable","reason":"not evaluated"});
    let mut shader_result = json!({"status":"unavailable","reason":"not analyzed"});
    let result = (|| -> Result<()> {
        let limit = args
            .max_chunk_mib
            .checked_mul(1024 * 1024)
            .ok_or("chunk capacity overflow")?;
        let total_limit = args
            .max_total_mib
            .checked_mul(1024 * 1024)
            .ok_or("total capacity overflow")?;
        if std::fs::metadata(&trace_path)?.len() > total_limit as u64 {
            return Err("input capacity exceeded".into());
        }
        let raw = std::fs::read(&trace_path)?;
        let version = container::version(&raw)?;
        summary["containerVersion"] = json!(version);
        let chunks = container::unpack(&raw, limit, total_limit)?;
        drop(raw);
        std::fs::create_dir(out.join("chunks"))?;
        for chunk in &chunks {
            std::fs::write(
                out.join(format!("chunks/chunk-{}.bin", chunk.id)),
                &chunk.bytes,
            )?;
        }
        summary["chunks"] = json!(chunks.iter().map(|c| &c.evidence).collect::<Vec<_>>());
        write_json(&out.join("chunks.json"), &summary["chunks"])?;
        std::fs::create_dir(out.join("schemas"))?;
        let pool = schema::load(
            version,
            args.nsight_host.as_deref(),
            args.schema_dir.as_deref(),
            &out.join("schemas"),
        )?;
        let data = &chunks
            .iter()
            .find(|c| c.id == 0)
            .ok_or("metadata chunk 0 missing")?
            .bytes;
        let trace = schema::trace(&pool, data)?;
        write_json(&out.join("metadata.json"), &metadata(&trace))?;
        let windows = analysis::gpu_windows(&trace)?;
        write_json(&out.join("gpu-windows.json"), &windows)?;
        summary["gpuWindows"] = json!(windows);
        if args.metadata_only {
            return Ok(());
        }
        let mut reference_encoded_sha256 = None;
        let mapping = if let (Some(path), Some(source), Some(index)) = (
            &args.xor_reference_trace,
            &args.xor_reference_spv,
            args.xor_reference_blob,
        ) {
            let raw = std::fs::read(path)?;
            if container::version(&raw)? != version {
                return Err("reference trace needs the same schema version".into());
            }
            let reference_chunks = container::unpack(&raw, limit, total_limit)?;
            drop(raw);
            let reference = schema::trace(
                &pool,
                &reference_chunks
                    .iter()
                    .find(|c| c.id == 0)
                    .ok_or("reference metadata missing")?
                    .bytes,
            )?;
            let plain = std::fs::read(source)?;
            let mapping =
                shaders::known_mapping(&reference, args.xor_reference_device, index, &plain)?;
            reference_encoded_sha256 = Some(sha256(
                &mapping
                    .iter()
                    .zip(&plain)
                    .map(|(a, b)| a ^ b)
                    .collect::<Vec<_>>(),
            ));
            summary["provenance"]["xorReference"] = json!({"capture":evidence(path)?,"source":evidence(source)?,"device":args.xor_reference_device,"blob":index,"mappingBytes":mapping.len(),"mappingSha256":sha256(&mapping),"identity":"caller-supplied reference; identity not independently verified; same-target derivation is circular"});
            Some(mapping)
        } else {
            None
        };
        let dir = out.join("shaders");
        std::fs::create_dir(&dir)?;
        shader_result = shaders::analyze(
            &trace,
            &windows,
            &dir,
            &shaders::Options {
                mapping: mapping.as_deref(),
                reference_encoded_sha256: reference_encoded_sha256.as_deref(),
                expected_spv: args.expected_spv_dir.as_deref(),
                cuda_bin: args.cuda_bin.as_deref(),
                host: args.nsight_host.as_deref(),
                pc_reasons: args.pc_reasons,
                pc_top: args.pc_top,
                max_pc_keys: args.max_pc_keys,
                internal_rt: args.internal_rt,
            },
        )?;
        if let Some(tool) = &args.spirv_dis {
            let source = correlation::correlate(&shader_result, &out, tool, &args.source_pair)?;
            shader_result["sourceCorrelation"] =
                json!({"path":"source-analysis.json","status":source["status"]});
            if source["status"] != "correlated" {
                shader_result["status"] = json!("partial");
            }
        }
        if args.shader_profiler
            && let Some(host) = &args.nsight_host
        {
            let exe = host.join("ngfx-mcp.exe");
            let native = (|| -> Result<Value> {
                if list(&trace, "devices").count() != 1 {
                    return Err("shader profiler needs one device".into());
                }
                summary["provenance"]["shaderProfilerHost"] = evidence(&exe)?;
                profiler::analyze(&exe, &trace_path, &out)
            })();
            summary["shaderProfiler"] = native.unwrap_or_else(|error| {
                shader_result["status"] = json!("partial");
                json!({"status":"unavailable","reason":error.to_string()})
            });
        }
        write_json(&out.join("shaders.json"), &shader_result)?;
        if let Some(host) = &args.nsight_host
            && chunks.iter().any(|c| c.id == 1)
            && list(&trace, "devices").count() == 1
            && list(&trace, "gpus").count() == 1
        {
            let names = if args.metric.is_empty() {
                DEFAULT_METRICS
                    .iter()
                    .map(|s| (*s).into())
                    .collect::<Vec<String>>()
            } else {
                let mut n = args.metric.clone();
                n.sort();
                n.dedup();
                n
            };
            write_json(
                &out.join("counter-request.json"),
                &json!({"windows":windows,"metrics":names}),
            )?;
            let process = shaders::run_tool(
                &std::env::current_exe()?,
                &[
                    "--counter-worker".into(),
                    std::fs::canonicalize(host)?.to_string_lossy().into_owned(),
                    out.to_string_lossy().into_owned(),
                ],
                &out.join("counter-worker"),
                Duration::from_secs(300),
            )?;
            if out.join("counters.json").is_file() {
                counters = serde_json::from_slice(&std::fs::read(out.join("counters.json"))?)?;
            } else {
                counters =
                    json!({"status":"unavailable","reason":"NVPerf worker failed without result"});
            }
            counters["worker"] = process;
            summary["provenance"]["nvperfHostLibrary"] =
                evidence(&host.join("nvperf_grfx_host.dll"))?;
        }
        write_json(&out.join("counters.json"), &counters)?;
        if counters["status"] == "decoded" && shader_result["status"] == "decoded" {
            summary["status"] = json!("decoded");
        }
        Ok(())
    })();
    if let Err(e) = result {
        summary["status"] = json!("failed");
        summary["errors"] = json!([{"component":"input/analysis","reason":e.to_string()}]);
    }
    let after = evidence(&trace_path)?;
    let unchanged = summary["provenance"]["input"]["sha256"] == after["sha256"];
    summary["provenance"]["inputSha256After"] = after["sha256"].clone();
    summary["provenance"]["inputUnchanged"] = json!(unchanged);
    if !unchanged {
        summary["status"] = json!("failed");
        summary["errors"]
            .as_array_mut()
            .ok_or("invalid errors array")?
            .push(json!({"component":"integrity","reason":"input changed during analysis"}));
    }
    summary["counters"] = json!({"status":counters["status"],"path":"counters.json"});
    summary["shaders"] = json!({"status":shader_result["status"],"path":"shaders.json"});
    report(&summary, &counters, &shader_result, &out)?;
    write_json(&out.join("summary.json"), &summary)?;
    println!(
        "{}",
        json!({"status":summary["status"],"summary":out.join("summary.json"),"errors":summary["errors"]})
    );
    Ok(match summary["status"].as_str() {
        Some("decoded") => 0,
        Some("failed") => 2,
        _ => 3,
    })
}
fn main() {
    let args = Args::parse();
    let result = if args.counter_worker.len() == 2 {
        worker(&args.counter_worker[0], &args.counter_worker[1]).map(|()| 0)
    } else if let Some(input) = &args.source_input {
        source_only(&args, input)
    } else {
        run(&args)
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("nsight_trace: {error}");
            std::process::exit(2);
        }
    }
}

fn source_only(args: &Args, input: &Path) -> Result<i32> {
    let input = std::fs::canonicalize(input)?;
    let out = std::path::absolute(args.out.as_deref().ok_or("--out is required")?)?;
    if out.exists() && (!out.is_dir() || std::fs::read_dir(&out)?.next().is_some()) {
        return Err("--out must be new or empty".into());
    }
    std::fs::create_dir_all(&out)?;
    let original = std::fs::read(input.join("shaders.json"))?;
    let mut shaders: Value = serde_json::from_slice(&original)?;
    for object in shaders["objects"]
        .as_array_mut()
        .ok_or("shader objects missing")?
    {
        if let Some(path) = object["path"].as_str() {
            let path = input.join("shaders").join(path);
            if sha256(&std::fs::read(&path)?)
                != object["decodedSha256"]
                    .as_str()
                    .ok_or("object SHA missing")?
            {
                return Err("exported shader hash changed".into());
            }
            object["path"] = json!(path);
        }
    }
    let source = correlation::correlate(
        &shaders,
        &out,
        args.spirv_dis.as_deref().ok_or("--spirv-dis is required")?,
        &args.source_pair,
    )?;
    write_json(
        &out.join("summary.json"),
        &json!({"status":source["status"],"sourceInput":input,"inputShadersSha256":sha256(&original)}),
    )?;
    println!(
        "{}",
        json!({"status":source["status"],"sourceAnalysis":out.join("source-analysis.json")})
    );
    Ok(if source["status"] == "correlated" {
        0
    } else {
        3
    })
}
