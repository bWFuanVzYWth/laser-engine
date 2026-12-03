// SPDX-License-Identifier: GPL-3.0-only
//! 显式 CUBIN/SPIR-V 配对、nvdisasm 指令与 NonSemantic 源位置的关联。
use crate::{
    Result,
    debug::{self, DebugIndex},
    sass, sha256, shaders, write_json,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, time::Duration};

/// 调用者指定的同设备 CUBIN/SPIR-V 对；不根据文件名猜配对。
#[derive(Clone, Debug)]
pub struct SourcePair {
    /// 捕获设备索引。
    pub device: usize,
    /// 用户 CUBIN module 索引。
    pub cubin: usize,
    /// graphics API SPIR-V module 索引。
    pub spirv: usize,
}
impl std::str::FromStr for SourcePair {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let parse = || -> Option<Self> {
            let (left, right) = s.split_once('=')?;
            let (device, cubin) = left.split_once(':')?;
            if ![device, cubin, right]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            {
                return None;
            }
            Some(Self {
                device: device.parse().ok()?,
                cubin: cubin.parse().ok()?,
                spirv: right.parse().ok()?,
            })
        };
        parse().ok_or_else(|| "source pair must be device:cubinModule=spirvModule".into())
    }
}
struct Association {
    device: usize,
    cubin: usize,
    spirv: usize,
    debug: usize,
    sass: sass::Index,
    file: String,
}
fn static_breakdown(index: &sass::Index, debug: &DebugIndex, file: &str) -> Value {
    let mut files = BTreeMap::<String, usize>::new();
    let mut functions = BTreeMap::<(String, String), usize>::new();
    let mut contexts = BTreeMap::<(String, String), usize>::new();
    let (mut total, mut unmapped) = (0, 0);
    for function in index.values() {
        for records in function.instructions.values() {
            if records.len() != 1 {
                continue;
            }
            let instruction = &records[0];
            total += 1;
            let location = if instruction.source_file.as_deref() == Some(file) {
                instruction
                    .source_line
                    .and_then(|n| debug.locations.get(&n))
            } else {
                None
            };
            let Some(location) = location else {
                unmapped += 1;
                continue;
            };
            let Some(file) = location["sourceFile"]
                .as_str()
                .or_else(|| location["functionSourceFile"].as_str())
            else {
                unmapped += 1;
                continue;
            };
            let name = location["function"].as_str().unwrap_or("");
            *files.entry(file.into()).or_default() += 1;
            *functions.entry((file.into(), name.into())).or_default() += 1;
            if !name.is_empty() {
                *contexts
                    .entry((name.into(), location["inlinedCallChain"].to_string()))
                    .or_default() += 1;
            }
        }
    }
    let mut files = files
        .into_iter()
        .map(|(file, n)| json!({"sourceFile":file,"staticInstructions":n}))
        .collect::<Vec<_>>();
    files.sort_by_key(|v| std::cmp::Reverse(v["staticInstructions"].as_u64()));
    let mut functions=functions.into_iter().map(|((file,name),n)|json!({"sourceFile":file,"function":name,"staticInstructions":n,"distinctInlineContexts":contexts.keys().filter(|(f,_)|f==&name).count()})).collect::<Vec<_>>();
    functions.sort_by_key(|v| std::cmp::Reverse(v["staticInstructions"].as_u64()));
    let mut contexts=contexts.into_iter().map(|((function,chain),n)|json!({"function":function,"inlinedCallChain":serde_json::from_str::<Value>(&chain).unwrap_or(Value::Null),"staticInstructions":n})).collect::<Vec<_>>();
    contexts.sort_by_key(|v| std::cmp::Reverse(v["staticInstructions"].as_u64()));
    json!({"staticInstructions":total,"unmappedStaticInstructions":unmapped,"files":files,"functions":functions,"inlineContexts":contexts,
        "note":"Static instruction occurrences only; optimized debug locations are approximate and do not measure dynamic work."})
}
fn read_bounded(path: &Path) -> Result<String> {
    if std::fs::metadata(path)?.len() > 64 * 1024 * 1024 {
        return Err("source listing exceeds 64 MiB".into());
    }
    Ok(std::fs::read_to_string(path)?)
}
fn anchor(index: &DebugIndex, instruction: &sass::Instruction) -> bool {
    let Some(line) = instruction.source_line else {
        return false;
    };
    if !instruction
        .source_file
        .as_ref()
        .is_some_and(|f| f.ends_with(".spv"))
    {
        return false;
    }
    // 驱动常把首指令关联到入口函数体内的 OpLoad，而非 OpFunction 本身。
    // 两者都必须在显式配对 SPIR-V 的入口函数内，且确实是已索引的可执行指令。
    let Some(text) = line.checked_sub(1).and_then(|n| index.lines.get(n)) else {
        return false;
    };
    if text.contains("= OpFunction ") {
        return index
            .entrypoints
            .iter()
            .any(|id| text.trim_start().starts_with(&format!("{id} =")));
    }
    index
        .locations
        .get(&line)
        .and_then(|v| v["spirvFunction"].as_str())
        .is_some_and(|id| index.entrypoints.contains(id))
        && !text.contains(" OpExtInst ")
        && !text.contains(" OpLabel")
}
/// 对明确配对的模块建立源码关联；只统计已导出的 PC，不外推未覆盖样本。
pub fn correlate(
    shaders: &Value,
    out: &Path,
    spirv_dis: &Path,
    pairs: &[SourcePair],
) -> Result<Value> {
    let objects = shaders["objects"]
        .as_array()
        .ok_or("shader objects missing")?;
    let functions = shaders["functions"]
        .as_array()
        .ok_or("shader functions missing")?;
    let dir = out.join("sources");
    std::fs::create_dir(&dir)?;
    let mut debugs = Vec::<(usize, usize, DebugIndex)>::new();
    let mut indices = Vec::new();
    let mut associations = Vec::new();
    let mut failures = Vec::new();
    for pair in pairs {
        let identity =
            json!({"device":pair.device,"cubinModule":pair.cubin,"spirvModule":pair.spirv});
        let result = (|| -> Result<()> {
            if indices
                .iter()
                .any(|a: &Association| a.device == pair.device && a.cubin == pair.cubin)
            {
                return Err("duplicate CUBIN source pair".into());
            }
            let object = |module| {
                objects
                    .iter()
                    .find(|o| o["device"] == pair.device && o["module"] == module)
                    .ok_or("source-pair module not exported")
            };
            let cubin = object(pair.cubin)?;
            let spirv = object(pair.spirv)?;
            if cubin["kind"] != "rtCoreUserCubin" || spirv["kind"] != "graphicsAPIModule" {
                return Err("source pair requires RT user CUBIN and graphics API SPIR-V".into());
            }
            if cubin["disassembly"]["success"] != true {
                return Err("paired CUBIN has no successful nvdisasm listing".into());
            }
            let debug_index = if let Some(i) = debugs
                .iter()
                .position(|(d, m, _)| *d == pair.device && *m == pair.spirv)
            {
                i
            } else {
                let path = out
                    .join("shaders")
                    .join(spirv["path"].as_str().ok_or("SPIR-V path missing")?);
                let tool = shaders::run_tool(
                    spirv_dis,
                    &[path.to_string_lossy().into_owned()],
                    &dir.join(format!(
                        "device-{}-module-{}.spvasm",
                        pair.device, pair.spirv
                    )),
                    Duration::from_secs(120),
                )?;
                if tool["success"] != true {
                    return Err("spirv-dis failed".into());
                }
                let listing = read_bounded(Path::new(
                    tool["stdout"].as_str().ok_or("listing path missing")?,
                ))?;
                let index = debug::parse(&listing)?;
                let mut sources = Vec::new();
                for (i, (original, code)) in index.sources.iter().enumerate() {
                    let target = format!(
                        "device-{}-module-{}-source-{i}.slang",
                        pair.device, pair.spirv
                    );
                    std::fs::write(dir.join(&target), code)?;
                    sources.push(json!({"originalPath":original,"path":target,"sha256":sha256(code.as_bytes())}));
                }
                write_json(
                    &dir.join(format!(
                        "device-{}-module-{}-sources.json",
                        pair.device, pair.spirv
                    )),
                    &sources,
                )?;
                debugs.push((pair.device, pair.spirv, index));
                debugs.len() - 1
            };
            let listing = read_bounded(Path::new(
                cubin["disassembly"]["stdout"]
                    .as_str()
                    .ok_or("SASS path missing")?,
            ))?;
            let index = sass::parse(&listing);
            let debug = &debugs[debug_index].2;
            let anchors = index
                .values()
                .filter_map(|f| {
                    f.instructions
                        .first_key_value()
                        .and_then(|(_, r)| (r.len() == 1).then(|| &r[0]))
                })
                .filter(|i| anchor(debug, i))
                .collect::<Vec<_>>();
            if anchors.is_empty() {
                return Err(
                    "no verified first-instruction association inside a SPIR-V entrypoint".into(),
                );
            }
            let files = anchors
                .iter()
                .filter_map(|i| i.source_file.as_ref())
                .collect::<std::collections::BTreeSet<_>>();
            if files.len() != 1 {
                return Err("ambiguous SPIR-V source filename".into());
            }
            let file = (*files.first().ok_or("source file missing")?).clone();
            let stats=index.iter().map(|(name,f)|json!({"symbol":name,"instructionCount":if f.ambiguous_offsets.is_empty(){Some(f.instructions.len())}else{None},"opcodeCounts":f.opcode_counts,"ambiguousOffsets":f.ambiguous_offsets})).collect::<Vec<_>>();
            let mut spirv_ops = BTreeMap::<String, usize>::new();
            for line in &debug.lines {
                let line = line.trim();
                let text = if line.starts_with('%') {
                    line.split_once('=').map(|(_, r)| r.trim())
                } else {
                    Some(line)
                };
                if let Some(text) = text {
                    let op = text.split_whitespace().next().unwrap_or("");
                    if op.starts_with("Op") {
                        *spirv_ops.entry(op.into()).or_default() += 1;
                    }
                }
            }
            associations.push(json!({"identity":identity,"status":if debug.diagnostics.is_empty(){"correlated"}else{"partial"},"anchorKind":"first SASS instruction belongs to explicitly paired SPIR-V entrypoint","anchorLines":anchors.iter().map(|i|i.source_line).collect::<Vec<_>>(),"debugDiagnostics":debug.diagnostics,"functions":stats,"staticSourceBreakdown":static_breakdown(&index,debug,&file),"spirvOpcodeCounts":spirv_ops}));
            indices.push(Association {
                device: pair.device,
                cubin: pair.cubin,
                spirv: pair.spirv,
                debug: debug_index,
                sass: index,
                file,
            });
            Ok(())
        })();
        if let Err(e) = result {
            failures.push(json!({"identity":identity,"reason":e.to_string()}));
        }
    }
    let mut windows = Vec::new();
    for window in shaders["pcWindows"]
        .as_array()
        .ok_or("PC windows missing")?
    {
        let mut counts = BTreeMap::<(usize, usize, String, u64, String), [u64; 257]>::new();
        let mut pcs = Vec::new();
        let (mut covered, mut mapped) = (0u64, 0u64);
        if let Some(rows) = window["pcHistogram"]["topPcs"].as_array() {
            for pc in rows {
                let n = pc["samples"].as_u64().unwrap_or(0);
                covered += n;
                let mut location = Value::Null;
                let mut instruction = Value::Null;
                if let Some(f) = pc["functionIndex"]
                    .as_u64()
                    .and_then(|i| functions.get(i as usize))
                    && let Some(a) = indices
                        .iter()
                        .find(|a| f["device"] == a.device && f["module"] == a.cubin)
                {
                    if let (Some(symbol), Some(offset)) =
                        (f["symbol"].as_str(), pc["functionOffset"].as_u64())
                        && let Some(i) = sass::lookup(&a.sass, symbol, offset)
                    {
                        instruction = json!(i);
                        if i.source_file.as_deref() == Some(&a.file)
                            && let Some(l) = i
                                .source_line
                                .and_then(|n| debugs[a.debug].2.locations.get(&n))
                        {
                            location = l.clone();
                        }
                    }
                    if let (Some(file), Some(line)) = (
                        location["sourceFile"].as_str(),
                        location["sourceLine"].as_u64(),
                    ) {
                        mapped += n;
                        let key = (
                            a.device,
                            a.spirv,
                            file.into(),
                            line,
                            location["function"].as_str().unwrap_or("").into(),
                        );
                        let row = counts.entry(key).or_insert([0; 257]);
                        row[256] += n;
                        if let Some(reasons) = pc["reasonSamples"].as_array() {
                            for r in reasons {
                                if let (Some(code), Some(n)) =
                                    (r["rawReasonCode"].as_u64(), r["samples"].as_u64())
                                    && code < 256
                                {
                                    row[code as usize] += n;
                                }
                            }
                        }
                    }
                }
                let mut row = pc.clone();
                row["location"] = location;
                row["instruction"] = instruction;
                pcs.push(row);
            }
        }
        let mut lines=counts.into_iter().map(|((device,module,file,line,function),n)|json!({"device":device,"spirvModule":module,"sourceFile":file,"sourceLine":line,"function":function,"samples":n[256],"noInstructionSamples":n[11],"reasonSamples":n[..256].iter().enumerate().filter(|(_,n)|**n>0).map(|(code,n)|json!({"rawReasonCode":code,"samples":n})).collect::<Vec<_>>()})).collect::<Vec<_>>();
        lines.sort_by_key(|v| std::cmp::Reverse(v["noInstructionSamples"].as_u64().unwrap_or(0)));
        windows.push(json!({"windowId":window["windowId"],"totalSamples":window["totalSamples"],"exportedPcSamples":covered,"sourceMappedSamples":mapped,"allPcsExported":Some(covered)==window["totalSamples"].as_u64(),"sourceLines":lines,"pcs":pcs}));
    }
    let result = json!({"status":if failures.is_empty()&&associations.iter().all(|a|a["status"]=="correlated"){"correlated"}else{"partial"},"associations":associations,"unavailable":failures,"windows":windows,
        "limitations":["Module pairs are explicit; entrypoint anchors do not independently prove full source identity.","Debug locations describe optimized compiler associations, not unique high-level execution costs.","Only exported PC samples are attributed; missing PCs are not extrapolated.","Stall consumers do not identify dependency producers; no instruction-cache miss count is inferred from no_instructions."]});
    write_json(&out.join("source-analysis.json"), &result)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_pair_syntax_is_unambiguous() {
        assert!("0:18=76".parse::<SourcePair>().is_ok());
        for s in ["0=1", "-1:2=3", "0:1=２", "0:1=2=3"] {
            assert!(s.parse::<SourcePair>().is_err());
        }
    }
    #[test]
    fn first_sass_instruction_can_point_inside_entrypoint_body() {
        let debug = DebugIndex {
            lines: vec!["%load = OpLoad %uint %instance".into()],
            locations: BTreeMap::from([(1, json!({"spirvFunction":"%closest_hit_main"}))]),
            entrypoints: std::collections::BTreeSet::from(["%closest_hit_main".into()]),
            diagnostics: vec![],
            sources: BTreeMap::new(),
        };
        let instruction = sass::Instruction {
            offset: 0,
            opcode: "SHF".into(),
            mnemonic: "SHF.R.S32.HI".into(),
            instruction: String::new(),
            source_file: Some("rchit.spv".into()),
            source_line: Some(1),
            sass_line: 1,
        };
        assert!(anchor(&debug, &instruction));
        let mut invalid = instruction;
        invalid.source_line = Some(2);
        assert!(!anchor(&debug, &invalid));
    }
}
