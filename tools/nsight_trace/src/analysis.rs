// SPDX-License-Identifier: GPL-3.0-only
//! GPU Ptimer 精确窗口和周期 counter 的重叠积分，不以 CPU 调用时间推测 GPU 耗时。
use crate::{
    Result,
    schema::{brief, field, message, messages, number, text},
};
use prost_reflect::DynamicMessage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// 旧工具默认诊断集；不能离线补出捕获时没有采集的硬件 counter。
pub const DEFAULT_METRICS: &[&str] = &[
    "gpu__time_duration.sum",
    "TriageSCG.sm__throughput.avg.pct_of_peak_sustained_elapsed",
    "sm__inst_executed.avg.pct_of_peak_sustained_elapsed",
    "lts__throughput.avg.pct_of_peak_sustained_elapsed",
    "LTS.TriageSCG.lts__throughput.avg.pct_of_peak_sustained_elapsed",
    "dramc__throughput.avg.pct_of_peak_sustained_elapsed",
    "dramc__read_throughput.avg.pct_of_peak_sustained_elapsed",
    "dramc__write_throughput.avg.pct_of_peak_sustained_elapsed",
    "pcie__throughput.avg.pct_of_peak_sustained_elapsed",
    "pcie__read_bytes.sum",
    "pcie__write_bytes.sum",
    "rtcore__cycles_executed.avg.pct_of_peak_sustained_elapsed",
    "rtcore__cycles_executed.sum",
    "tpc__warps_active_shader_cs_realtime.avg.pct_of_peak_sustained_elapsed",
    "tpc__warps_active_shader_cs_realtime.avg.per_cycle_elapsed",
    "tpc__warps_launched_shader_cs.sum",
    "tpc__warp_launch_cycles_stalled_shader_cs_reason_register_allocation.avg.pct_of_peak_sustained_elapsed",
    "smsp__inst_executed.sum",
    "smsp__thread_inst_executed.sum",
    "smsp__average_thread_inst_executed_per_inst_executed.pct",
    "lts__average_t_sector_hit_rate_realtime.pct",
    "lts__t_bytes_op_read.sum",
    "lts__t_bytes_op_write.sum",
    "lts__t_sectors.sum",
    "l1tex__t_bytes_pipe_lsu_mem_local_op_ld.sum",
    "l1tex__t_bytes_pipe_lsu_mem_local_op_st.sum",
];

/// GPU 半开时间窗口；缺失或歧义时间戳不会生成 duration。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    /// 在本次捕获内唯一的层级编号。
    pub id: String,
    /// 设备地址命名空间。
    pub device: usize,
    /// 原始 Vulkan 调用名；帧窗口为 None。
    pub function: Option<String>,
    /// 当前 bind point 的管线句柄。
    pub pipeline: Option<String>,
    /// 原始捕获参数，未从预计源码修正。
    pub parameters: Option<Value>,
    /// Ptimer 起点。
    pub start_ns: Option<u64>,
    /// Ptimer 终点。
    pub end_ns: Option<u64>,
    /// 只有相邻、单值、正向时间戳才有耗时。
    pub duration_ns: Option<u64>,
    /// 完全包含该调用的捕获帧。
    pub contained_frame_ids: Vec<String>,
}
/// 帧、工作调用及时间戳诊断；并发窗口不能相加为整帧工作量。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuWindows {
    /// 单位固定为 ns。
    pub time_unit: String,
    /// 当前审查 profile 的 GPU Ptimer 时钟。
    pub clock: String,
    /// 捕获的 present 帧窗口。
    pub frames: Vec<Window>,
    /// Dispatch/TraceRays 工作调用。
    pub dispatches: Vec<Window>,
    /// 每个 command stream 的歧义和越界索引。
    pub streams: Vec<Value>,
}
impl GpuWindows {
    /// 遍历帧和调用，保持捕获中各自的顺序。
    pub fn all(&self) -> impl Iterator<Item = &Window> {
        self.frames.iter().chain(&self.dispatches)
    }
}
fn argument<'a>(call: &'a DynamicMessage, name: &str) -> Option<&'a DynamicMessage> {
    let mut args = messages(call, "arguments").filter(|m| text(m, "name") == Some(name));
    let arg = args.next()?;
    if args.next().is_none() {
        Some(arg)
    } else {
        None
    }
}
/// 只接受调用前后两个唯一的单时钟域 Ptimer；保留无时间戳调用的参数证据。
pub fn gpu_windows(trace: &DynamicMessage) -> Result<GpuWindows> {
    let mut frames = Vec::new();
    let mut dispatches = Vec::new();
    let mut streams = Vec::new();
    for (di, device) in messages(trace, "devices").enumerate() {
        for (swi, swapchain) in messages(device, "swapchains").enumerate() {
            let frames_field = match field(swapchain, "UseApplicationFramesForRegionOfInterest") {
                Some(prost_reflect::Value::Bool(true)) => "ApplicationFrames",
                _ if swapchain.has_field_by_name("Frames") => "Frames",
                _ => "PresentedFrames",
            };
            for (fi, frame) in messages(swapchain, frames_field).enumerate() {
                let start = number(frame, "Start").ok_or("frame start missing")?;
                let end = number(frame, "End").ok_or("frame end missing")?;
                if end <= start {
                    return Err("GPU frame has nonpositive duration".into());
                }
                frames.push(Window {
                    id: format!("device-{di}/swapchain-{swi}/frame-{fi}"),
                    device: di,
                    function: None,
                    pipeline: None,
                    parameters: None,
                    start_ns: Some(start),
                    end_ns: Some(end),
                    duration_ns: Some(end - start),
                    contained_frame_ids: vec![],
                });
            }
        }
        for (qi, queue) in messages(device, "CommandQueues").enumerate() {
            for (si, stream) in messages(queue, "CommandStreams").enumerate() {
                let calls = messages(stream, "Calls").collect::<Vec<_>>();
                let mut times = vec![None; calls.len() + 1];
                let mut seen = vec![false; calls.len() + 1];
                let mut ambiguous = Vec::new();
                let mut invalid = Vec::new();
                for t in messages(stream, "Timestamps") {
                    let ci = usize::try_from(number(t, "NextCallIndex").unwrap_or(0))?;
                    if ci > calls.len() {
                        invalid.push(ci);
                        continue;
                    }
                    let values = messages(t, "Values").collect::<Vec<_>>();
                    if values.len() != 1 || seen[ci] {
                        times[ci] = None;
                        ambiguous.push(ci);
                        seen[ci] = true;
                    } else {
                        times[ci] = number(values[0], "PtimerValue");
                        seen[ci] = true;
                    }
                }
                ambiguous.sort_unstable();
                ambiguous.dedup();
                let mut bindings = BTreeMap::new();
                let mut work = Vec::new();
                for (ci, call) in calls.iter().enumerate() {
                    let name = text(call, "functionName").unwrap_or("");
                    if name == "vkCmdBindPipeline"
                        && let (Some(bind), Some(pipe)) = (
                            argument(call, "pipelineBindPoint"),
                            argument(call, "pipeline"),
                        )
                        && let (Some(bind), Some(pipe)) = (
                            message(bind, "int32Value").and_then(|m| number(m, "value")),
                            message(pipe, "handleValue").and_then(|m| text(m, "handle")),
                        )
                    {
                        bindings.insert(bind, pipe.to_owned());
                    }
                    if !name.contains("Dispatch") && !name.contains("TraceRays") {
                        continue;
                    }
                    let duration = times[ci]
                        .zip(times[ci + 1])
                        .and_then(|(a, b)| (b > a).then(|| b - a));
                    dispatches.push(Window {
                        id: format!("device-{di}/queue-{qi}/stream-{si}/call-{ci}"),
                        device: di,
                        function: Some(name.into()),
                        pipeline: bindings
                            .get(&if name.contains("TraceRays") {
                                1_000_165_000
                            } else {
                                1
                            })
                            .cloned(),
                        parameters: Some(brief(call)),
                        start_ns: times[ci],
                        end_ns: times[ci + 1],
                        duration_ns: duration,
                        contained_frame_ids: vec![],
                    });
                    work.push(ci);
                }
                streams.push(json!({"device":di,"queue":qi,"stream":si,"workCalls":work,
                    "ambiguousTimestampCallIndices":ambiguous,"outOfRangeTimestampCallIndices":invalid}));
            }
        }
    }
    for call in &mut dispatches {
        if let (Some(start), Some(end), Some(_)) = (call.start_ns, call.end_ns, call.duration_ns) {
            call.contained_frame_ids = frames
                .iter()
                .filter(|f| {
                    f.device == call.device && f.start_ns <= Some(start) && f.end_ns >= Some(end)
                })
                .map(|f| f.id.clone())
                .collect();
        }
    }
    Ok(GpuWindows {
        time_unit: "nanoseconds".into(),
        clock: "GPU Ptimer (reviewed WRPV profile)".into(),
        frames,
        dispatches,
        streams,
    })
}

/// 一次周期采样；values 与请求指标顺序一致，不可用值是 None。
pub struct CounterSample {
    /// 原始 range 编号。
    pub range: usize,
    /// GPU Ptimer 起点。
    pub start: u64,
    /// GPU Ptimer 终点。
    pub end: u64,
    /// NVPerf status，成功为 0。
    pub status: i32,
    /// 有限测量或缺失值。
    pub values: Vec<Option<f64>>,
}
/// 从已识别的指标后缀推断单位；未知后缀不猜测。
pub fn metric_unit(name: &str) -> &'static str {
    if name.ends_with(".pct") || name.contains(".pct_of_peak_") {
        return "percent";
    }
    if name.ends_with(".per_cycle_elapsed") || name.ends_with(".per_cycle_active") {
        return "per_cycle";
    }
    if name.ends_with(".sum") {
        for (needle, unit) in [
            ("bytes", "bytes"),
            ("time_duration", "nanoseconds"),
            ("cycles", "cycles"),
            ("inst_executed", "instructions"),
            ("warps", "warps"),
            ("sectors", "sectors"),
        ] {
            if name.contains(needle) {
                return unit;
            }
        }
    }
    "unknown (metric-name inference unavailable)"
}
/// 以重叠 ns 加权百分比，按采样区间内均匀假设分摊 count；拒绝重叠样本以防重复覆盖。
pub fn aggregate(rows: &[CounterSample], start: u64, end: u64, names: &[String]) -> Result<Value> {
    if end <= start {
        return Err("aggregation window must have positive duration".into());
    }
    let mut ordered = rows.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|r| r.start);
    let mut previous = None;
    let mut overlaps = Vec::new();
    for row in ordered {
        if row.end <= row.start || previous.is_some_and(|p| row.start < p) {
            return Err("nonpositive or overlapping periodic counter ranges".into());
        }
        if row.values.len() != names.len() {
            return Err("counter metric count mismatch".into());
        }
        previous = Some(row.end);
        let ns = row.end.min(end).saturating_sub(row.start.max(start));
        if ns > 0 {
            overlaps.push((row, ns));
        }
    }
    let covered = overlaps.iter().map(|(_, ns)| ns).sum::<u64>();
    let mut metrics = serde_json::Map::new();
    for (i, name) in names.iter().enumerate() {
        let mut duration = 0;
        let mut finite_samples = 0;
        let mut weighted = 0.;
        let mut prorated = 0.;
        let mut min = None::<f64>;
        let mut max = None::<f64>;
        for &(r, ns) in &overlaps {
            if let Some(v) = r.values[i].filter(|v| v.is_finite()) {
                duration += ns;
                finite_samples += 1;
                weighted += v * ns as f64;
                prorated += v * ns as f64 / (r.end - r.start) as f64;
                min = Some(min.map_or(v, |x| x.min(v)));
                max = Some(max.map_or(v, |x| x.max(v)));
            }
        }
        metrics.insert(name.clone(),json!({"unit":metric_unit(name),"unitSource":"metricNameSuffix",
            "durationWeightedMean":(duration>0).then(||weighted/duration as f64),"min":min,"max":max,
            "validDurationNs":duration,"finiteSampleCount":finite_samples,"overlapProratedSum":(duration>0 && name.ends_with(".sum")).then_some(prorated)}));
    }
    let mut derived = Value::Null;
    if let (Some(wi), Some(ti)) = (
        names.iter().position(|s| s == "smsp__inst_executed.sum"),
        names
            .iter()
            .position(|s| s == "smsp__thread_inst_executed.sum"),
    ) {
        let (mut warp, mut thread, mut paired) = (0., 0., 0u64);
        for &(r, ns) in &overlaps {
            if let (Some(w), Some(t)) = (r.values[wi], r.values[ti])
                && w.is_finite()
                && t.is_finite()
            {
                let k = ns as f64 / (r.end - r.start) as f64;
                warp += w * k;
                thread += t * k;
                paired += ns;
            }
        }
        derived = json!({"pairedCoveredNs":paired,"activeLanesPerWarpInstruction":(warp>0.).then(||thread/warp),
            "activeLanePercent":(warp>0.).then(||thread/(32.*warp)*100.),"proratedWarpInstructions":(paired>0).then_some(warp),"proratedThreadInstructions":(paired>0).then_some(thread)});
    }
    Ok(
        json!({"startNs":start,"endNs":end,"durationNs":end-start,"coveredNs":covered,"coverage":covered as f64/(end-start) as f64,
        "sampleCount":overlaps.len(),"metrics":metrics,"derivedSimtActivity":derived}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clips_counts_weights_percent_and_preserves_missing_coverage() {
        let names = vec![
            "pcie__read_bytes.sum".into(),
            "sm.pct".into(),
            "missing.sum".into(),
        ];
        let rows = vec![
            CounterSample {
                range: 0,
                start: 0,
                end: 10,
                status: 0,
                values: vec![Some(100.), Some(20.), None],
            },
            CounterSample {
                range: 1,
                start: 10,
                end: 30,
                status: 0,
                values: vec![Some(400.), Some(80.), None],
            },
        ];
        let v = aggregate(&rows, 5, 35, &names).unwrap();
        assert_eq!(v["coveredNs"], 25);
        assert_eq!(v["metrics"][&names[0]]["overlapProratedSum"], 450.);
        assert_eq!(v["metrics"][&names[1]]["durationWeightedMean"], 68.);
        assert!(v["metrics"][&names[2]]["durationWeightedMean"].is_null());
        assert!(aggregate(&rows, 0, 0, &names).is_err());
    }
    #[test]
    fn overlapping_samples_cannot_double_count() {
        let rows = vec![
            CounterSample {
                range: 0,
                start: 0,
                end: 10,
                status: 0,
                values: vec![],
            },
            CounterSample {
                range: 1,
                start: 9,
                end: 11,
                status: 0,
                values: vec![],
            },
        ];
        assert!(aggregate(&rows, 0, 20, &[]).is_err());
    }
}
