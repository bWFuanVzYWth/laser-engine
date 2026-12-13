// SPDX-License-Identifier: GPL-3.0-only
//! 16B PC 记录的时间窗口归属；reason 的解释同时校验插件 hash、架构与版本。
use crate::{
    Result,
    analysis::GpuWindows,
    container::u64_at,
    schema::{bytes, message, messages, number},
    sha256,
};
use prost_reflect::DynamicMessage;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const REASONS: &[&str] = &[
    "misc",
    "drain",
    "imc_miss",
    "barrier",
    "membar",
    "sleeping",
    "branch_resolving",
    "wait",
    "long_scoreboard",
    "long_scoreboard",
    "short_scoreboard",
    "no_instructions",
    "math_pipe_throttle",
    "tex_throttle",
    "mio_throttle",
    "lg_throttle",
    "mio_throttle",
    "dispatch_stall",
    "selected",
    "not_selected",
    "misc",
];
pub(crate) fn reason_profile(
    trace: &DynamicMessage,
    host: Option<&Path>,
    requested: bool,
) -> Value {
    if !requested {
        return Value::Null;
    }
    let gpus = messages(trace, "gpus").collect::<Vec<_>>();
    if gpus.len() != 1 {
        return json!({"status":"unavailable","reason":"single captured GPU identity required"});
    }
    let gpu = gpus[0];
    let kind = message(gpu, "gpuType");
    let arch = kind.and_then(|m| number(m, "Arch"));
    let implementation = kind.and_then(|m| number(m, "Impl"));
    let versions = message(gpu, "SamplingData")
        .map(|s| {
            messages(s, "PcSamplingPerSM")
                .filter(|m| {
                    !bytes(m, "pcSamplesStorage").is_empty()
                        || !bytes(m, "timestampsStorage").is_empty()
                })
                .map(|m| number(m, "version"))
                .collect::<std::collections::BTreeSet<_>>()
        })
        .unwrap_or_default();
    let version = if versions.len() == 1 {
        versions.first().copied().flatten()
    } else {
        None
    };
    let mut result =
        json!({"status":"unavailable","arch":arch,"impl":implementation,"recordVersion":version});
    if (arch, implementation, version) != (Some(400), Some(2), Some(1)) {
        result["reason"] = json!("unreviewed architecture/implementation/PC record version");
        return result;
    }
    let Some(path) = host.map(|h| h.join("Plugins/WarpVizPlugin/WarpVizPlugin.dll")) else {
        result["reason"] = json!("explicit plugin required for reason mapping");
        return result;
    };
    match std::fs::read(&path) {
        Ok(data) => {
            let hash = sha256(&data);
            result["pluginPath"] = json!(path);
            result["pluginSha256"] = json!(hash);
            let version = match hash.as_str() {
                "e6ea6618cbf9be0c5ee143a1213159a9130f94b34347243275db8afb0437aa12" => "2026.1.0",
                "db7a9086b701f7a2db53da31c474e242c158d449a1a07c38a72683ecb29b5c0a" => "2026.4.1",
                _ => {
                    result["reason"] =
                        json!("unreviewed WarpVizPlugin.dll SHA256; raw codes uninterpreted");
                    return result;
                }
            };
            result["status"] = json!("decoded");
            result["profileId"] = json!(format!("ngfx-{version}-arch400-impl2-persm1"));
            result["reasons"] = json!(
                REASONS
                    .iter()
                    .map(|r| format!("smsp__pcsamp_warps_issue_stalled_{r}"))
                    .collect::<Vec<_>>()
            );
        }
        Err(e) => result["reason"] = json!(e.to_string()),
    }
    result
}
fn reason(code: u8, enabled: bool) -> Option<String> {
    if enabled {
        REASONS
            .get(usize::from(code))
            .map(|r| format!("smsp__pcsamp_warps_issue_stalled_{r}"))
    } else {
        None
    }
}
struct Counts {
    total: u64,
    unmapped: u64,
    functions: Vec<u64>,
    function_reasons: Vec<[u64; 256]>,
    reasons: [u64; 256],
    unmapped_reasons: [u64; 256],
    pairs: BTreeMap<(u64, u64), u64>,
}
fn ranges(functions: &[Value]) -> Result<Vec<(u64, u64, usize)>> {
    let mut ranges = Vec::new();
    for (i, f) in functions.iter().enumerate() {
        if let (Some(start), Some(size)) = (f["gpuVA"].as_u64(), f["bytes"].as_u64()) {
            ranges.push((
                start,
                start
                    .checked_add(size)
                    .ok_or("GPU function range overflow")?,
                i,
            ));
        }
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|v| v[0].1 > v[1].0) {
        return Err("overlapping GPU function ranges; ambiguous PC attribution".into());
    }
    Ok(ranges)
}
fn owner(pc: u64, ranges: &[(u64, u64, usize)]) -> Option<(usize, u64)> {
    let index = ranges.partition_point(|r| r.0 <= pc).checked_sub(1)?;
    let &(start, end, function) = ranges.get(index)?;
    (pc < end).then_some((function, pc - start))
}
fn top<T: Ord + Copy>(counts: &BTreeMap<T, u64>, n: usize) -> Vec<(T, u64)> {
    let mut values = counts
        .iter()
        .map(|(&key, &count)| (key, count))
        .collect::<Vec<_>>();
    values.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    values.truncate(n);
    values
}
pub(crate) fn samples(
    trace: &DynamicMessage,
    functions: &[Value],
    windows: &GpuWindows,
    pc_top: usize,
    max_keys: usize,
    profile: &Value,
) -> Result<Vec<Value>> {
    if max_keys == 0 {
        return Err("PC key budget must be positive".into());
    }
    if messages(trace, "devices").count() != 1 || messages(trace, "gpus").count() != 1 {
        return Err("PC address association requires one GPU/device".into());
    }
    let sampling = messages(trace, "gpus")
        .next()
        .and_then(|g| message(g, "SamplingData"))
        .ok_or("PC sampling data missing")?;
    let ranges = ranges(functions)?;
    let scopes = windows
        .all()
        .filter(|w| w.duration_ns.is_some())
        .collect::<Vec<_>>();
    let mut counts = scopes
        .iter()
        .map(|_| Counts {
            total: 0,
            unmapped: 0,
            functions: vec![0; functions.len()],
            function_reasons: vec![[0; 256]; functions.len()],
            reasons: [0; 256],
            unmapped_reasons: [0; 256],
            pairs: BTreeMap::new(),
        })
        .collect::<Vec<_>>();
    let enabled = profile["status"] == "decoded";
    let mut keys = 0;
    let mut exhausted = false;
    for sm in messages(sampling, "PcSamplingPerSM") {
        let pcs = bytes(sm, "pcSamplesStorage");
        let times = bytes(sm, "timestampsStorage");
        if (!pcs.is_empty() || !times.is_empty()) && number(sm, "version") != Some(1) {
            return Err("unsupported PC record version".into());
        }
        if !pcs.len().is_multiple_of(16) || !times.len().is_multiple_of(16) {
            return Err("PC storage is not 16-byte records".into());
        }
        let (mut previous, mut previous_time) = (0, None);
        for t in times.as_chunks::<16>().0 {
            let time = u64_at(t, 0)?;
            let end = usize::try_from(u64_at(t, 8)?)?;
            if end < previous || end > pcs.len() / 16 || previous_time.is_some_and(|p| time < p) {
                return Err("PC timestamps/boundaries nonmonotonic or out of bounds".into());
            }
            let selected = scopes
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    w.start_ns.is_some_and(|s| s <= time) && w.end_ns.is_some_and(|e| time < e)
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            if !selected.is_empty() {
                for record in pcs[previous * 16..end * 16].as_chunks::<16>().0 {
                    let pc = u64_at(record, 0)?;
                    let raw = u64_at(record, 8)?;
                    let function = owner(pc, &ranges);
                    let code = ((raw >> 40) & 255) as u8;
                    for &i in &selected {
                        let c = &mut counts[i];
                        c.total += 1;
                        if let Some((f, _)) = function {
                            c.functions[f] += 1;
                        } else {
                            c.unmapped += 1;
                        }
                        if enabled {
                            c.reasons[usize::from(code)] += 1;
                            if let Some((f, _)) = function {
                                c.function_reasons[f][usize::from(code)] += 1;
                            } else {
                                c.unmapped_reasons[usize::from(code)] += 1;
                            }
                        }
                        if pc_top > 0 && !exhausted {
                            if !c.pairs.contains_key(&(pc, raw)) {
                                if keys == max_keys {
                                    exhausted = true;
                                } else {
                                    keys += 1;
                                }
                            }
                            if !exhausted {
                                *c.pairs.entry((pc, raw)).or_default() += 1;
                            }
                        }
                    }
                }
            }
            previous = end;
            previous_time = Some(time);
        }
        if previous != pcs.len() / 16 {
            return Err("unindexed trailing PC records".into());
        }
    }
    let mut output = Vec::new();
    for (window, c) in scopes.iter().zip(counts) {
        let mut row = json!({"windowId":window.id,"totalSamples":c.total,"unmappedSamples":c.unmapped,
            "activeFunctions":c.functions.iter().enumerate().filter(|(_,n)|**n>0).map(|(i,n)|json!({"functionIndex":i,"samples":n})).collect::<Vec<_>>()});
        if enabled {
            let reason_rows = |counts: &[u64; 256]| {
                counts.iter().enumerate().filter(|(_,n)|**n>0).map(|(i,n)|json!({"rawReasonCode":i,"metric":reason(i as u8,true),"samples":n})).collect::<Vec<_>>()
            };
            row["functionReasons"] = json!(
                c.function_reasons
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| c.functions[*i] > 0)
                    .map(|(i, reasons)| json!({"functionIndex":i,"counts":reason_rows(reasons)}))
                    .collect::<Vec<_>>()
            );
            row["unmappedReasons"] = json!(reason_rows(&c.unmapped_reasons));
        }
        if !profile.is_null() {
            row["pcReasons"] = if enabled {
                let reason_counts=c.reasons.iter().enumerate().filter(|(_,n)|**n>0).map(|(i,n)|json!({"rawReasonCode":i,"metric":reason(i as u8,true),"samples":n})).collect::<Vec<_>>();
                let unknown = c.reasons[REASONS.len()..].iter().sum::<u64>();
                json!({"status":if unknown>0{"partial"}else{"decoded"},"profileId":profile["profileId"],"unknownSamples":unknown,"counts":reason_counts})
            } else {
                json!({"status":"unavailable","reason":profile["reason"]})
            };
        }
        if pc_top > 0 {
            row["pcHistogram"] = if exhausted {
                json!({"status":"unavailable","reason":"global PC/raw key budget exceeded","maxKeys":max_keys})
            } else {
                let record = |pc: u64, raw: Option<u64>, count: u64| {
                    let function = owner(pc, &ranges);
                    let mut r = json!({"pc":format!("0x{pc:016x}"),"samples":count,"functionIndex":function.map(|f|f.0),"functionOffset":function.map(|f|f.1)});
                    if let Some(raw) = raw {
                        r["rawSecondU64"] = json!(format!("0x{raw:016x}"));
                        if enabled {
                            r["rawReasonCode"] = json!((raw >> 40) & 255);
                            r["reasonMetric"] = json!(reason(((raw >> 40) & 255) as u8, true));
                        }
                    }
                    r
                };
                let raw_top = top(&c.pairs, pc_top)
                    .into_iter()
                    .map(|((pc, raw), count)| record(pc, Some(raw), count))
                    .collect::<Vec<_>>();
                let mut pc_counts = BTreeMap::<u64, u64>::new();
                let mut pc_reasons = BTreeMap::<(u64, u8), u64>::new();
                for (&(pc, raw), &n) in &c.pairs {
                    *pc_counts.entry(pc).or_default() += n;
                    if enabled {
                        *pc_reasons
                            .entry((pc, ((raw >> 40) & 255) as u8))
                            .or_default() += n;
                    }
                }
                let pcs=top(&pc_counts,pc_top).into_iter().map(|(pc,count)|{let mut r=record(pc,None,count);if enabled{r["reasonSamples"]=json!(pc_reasons.range((pc,0)..=(pc,255)).map(|(&(_,code),&n)|json!({"rawReasonCode":code,"metric":reason(code,true),"samples":n})).collect::<Vec<_>>());}r}).collect::<Vec<_>>();
                json!({"status":"decoded","requestedTop":pc_top,"maxKeys":max_keys,"uniquePairs":c.pairs.len(),"globalUniquePairs":keys,"top":raw_top,"topPcs":pcs})
            };
        }
        output.push(row);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn function_ranges_are_half_open_and_cannot_overlap() {
        let list = vec![json!({"gpuVA":10,"bytes":16})];
        let r = ranges(&list).unwrap();
        assert_eq!(owner(10, &r), Some((0, 0)));
        assert_eq!(owner(25, &r), Some((0, 15)));
        assert_eq!(owner(26, &r), None);
        assert!(ranges(&[list[0].clone(), json!({"gpuVA":25,"bytes":1})]).is_err());
    }
    #[test]
    fn duplicate_reason_names_keep_distinct_raw_codes() {
        assert_eq!(reason(8, true), reason(9, true));
        assert_eq!(reason(255, true), None);
        assert_eq!(reason(8, false), None);
    }
}
