// SPDX-License-Identifier: GPL-3.0-only
//! 隔离子进程中的 Windows x64 graphics NVPerf host ABI。
//! 只调用离线 host 白名单；不加载 driver、target、capture/replay 或 sampling session API。
use crate::{
    Result,
    analysis::{CounterSample, GpuWindows, aggregate},
    sha256,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_void},
    io::Write,
    path::Path,
};

#[repr(C)]
struct Header {
    size: usize,
    private: *mut c_void,
}
macro_rules! params {($name:ident {$($field:ident:$ty:ty),* $(,)?})=>{
    #[repr(C)] struct $name {header:Header,$($field:$ty),*}
    impl Default for $name {fn default()->Self {
        // 这些私有 ABI 结构仅含整数和原始指针；全零合法，size 按已审查 host ABI 协商。
        let mut value:Self=unsafe{std::mem::zeroed()};value.header.size=size_of::<Self>();value
    }}
};}
params!(Init {});
params!(Chip {image:*const u8,image_size:usize,name:*const c_char});
params!(Ranges {image:*const u8,count:usize});
params!(Info {image:*const u8,image_size:usize,total:usize,populated:usize,completed:usize});
params!(SampleTime {image:*const u8,index:usize,start:u64,end:u64});
params!(ScratchSize {chip:*const c_char,bytes:usize});
params!(EvaluatorInit {scratch:*mut u8,scratch_size:usize,chip:*const c_char,image:*const u8,image_size:usize,evaluator:*mut c_void});
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Request {
    index: usize,
    metric_type: u8,
    rollup: u8,
    submetric: u16,
}
const REQUEST_SIZE: usize = std::mem::offset_of!(Request, submetric) + size_of::<u16>();
params!(Convert {evaluator:*mut c_void,name:*const c_char,request:*mut Request,request_size:usize});
params!(Evaluate {evaluator:*mut c_void,requests:*const Request,count:usize,request_size:usize,stride:usize,image:*const u8,image_size:usize,index:usize,isolated:u8,values:*mut f64});
params!(Destroy {evaluator:*mut c_void});
params!(Attributes {evaluator:*mut c_void,image:*const u8,image_size:usize});

const FUNCTIONS: &[&str] = &[
    "NVPW_InitializeHost",
    "NVPW_CounterData_GetChipName",
    "NVPW_CounterData_GetNumRanges",
    "NVPW_PeriodicSampler_CounterData_GetInfo",
    "NVPW_PeriodicSampler_CounterData_GetSampleTime",
    "NVPW_Device_MetricsEvaluator_CalculateScratchBufferSize",
    "NVPW_Device_MetricsEvaluator_Initialize",
    "NVPW_MetricsEvaluator_SetDeviceAttributes",
    "NVPW_MetricsEvaluator_ConvertMetricNameToMetricEvalRequest",
    "NVPW_MetricsEvaluator_EvaluateToGpuValues",
    "NVPW_MetricsEvaluator_Destroy",
];
struct Host {
    library: libloading::Library,
}
impl Host {
    fn new(path: &Path) -> Result<Self> {
        if !cfg!(all(windows, target_pointer_width = "64")) {
            return Err("NVPerf host ABI requires Windows x64".into());
        }
        #[cfg(windows)]
        // DLL 由调用方明确选择，只在其目录和 Windows 默认安全搜索目录解析依赖。
        let library =
            unsafe { libloading::os::windows::Library::load_with_flags(path, 0x100 | 0x1000)? }
                .into();
        #[cfg(not(windows))]
        let library = unsafe { libloading::Library::new(path)? };
        Ok(Self { library })
    }
    fn call<T>(&self, name: &str, params: &mut T) -> Result<i32> {
        if !FUNCTIONS.contains(&name) {
            return Err("NVPerf function outside host whitelist".into());
        }
        // 调用点仅传入上方 repr(C) 对应结构；借用的输入/输出缓冲覆盖整个同步调用。
        let function: libloading::Symbol<unsafe extern "C" fn(*mut T) -> i32> =
            unsafe { self.library.get(name.as_bytes())? };
        Ok(unsafe { function(params) })
    }
    fn checked<T>(&self, name: &str, params: &mut T) -> Result<()> {
        let status = self.call(name, params)?;
        if status != 0 {
            return Err(format!("{name} failed with NVPerf status {status}").into());
        }
        Ok(())
    }
}

/// 读取已导出的 counter image、求值并汇总；只在专用 worker 中调用。
/// image、scratch、请求及 evaluator 均由这一次调用拥有，evaluator 在卸载 DLL 前释放。
pub fn evaluate(
    host_dir: &Path,
    image_path: &Path,
    windows: &GpuWindows,
    names: &[String],
    out: &Path,
) -> Result<Value> {
    let dll = std::fs::canonicalize(host_dir.join("nvperf_grfx_host.dll"))?;
    let host = Host::new(&dll)?;
    host.checked("NVPW_InitializeHost", &mut Init::default())?;
    let data = std::fs::read(image_path)?;
    let mut chip = Chip {
        image: data.as_ptr(),
        image_size: data.len(),
        ..Default::default()
    };
    host.checked("NVPW_CounterData_GetChipName", &mut chip)?;
    if chip.name.is_null() {
        return Err("counter image has no chip name".into());
    }
    // GetChipName 返回 host 所有的零终止串，DLL 在本函数退出前保持加载。
    let chip_name = unsafe { CStr::from_ptr(chip.name) }.to_str()?.to_owned();
    let mut size = ScratchSize {
        chip: chip.name,
        ..Default::default()
    };
    host.checked(
        "NVPW_Device_MetricsEvaluator_CalculateScratchBufferSize",
        &mut size,
    )?;
    if size.bytes > 512 * 1024 * 1024 {
        return Err("NVPerf scratch capacity exceeded".into());
    }
    let mut scratch = vec![0u8; size.bytes];
    let mut init = EvaluatorInit {
        scratch: scratch.as_mut_ptr(),
        scratch_size: scratch.len(),
        chip: chip.name,
        image: data.as_ptr(),
        image_size: data.len(),
        ..Default::default()
    };
    host.checked("NVPW_Device_MetricsEvaluator_Initialize", &mut init)?;
    if init.evaluator.is_null() {
        return Err("NVPerf returned null evaluator".into());
    }
    let result = (|| {
        host.checked(
            "NVPW_MetricsEvaluator_SetDeviceAttributes",
            &mut Attributes {
                evaluator: init.evaluator,
                image: data.as_ptr(),
                image_size: data.len(),
                ..Default::default()
            },
        )?;
        let mut ranges = Ranges {
            image: data.as_ptr(),
            ..Default::default()
        };
        host.checked("NVPW_CounterData_GetNumRanges", &mut ranges)?;
        let mut info = Info {
            image: data.as_ptr(),
            image_size: data.len(),
            ..Default::default()
        };
        host.checked("NVPW_PeriodicSampler_CounterData_GetInfo", &mut info)?;
        if ranges.count > 1_000_000 {
            return Err("counter range capacity exceeded".into());
        }
        let mut requests = Vec::new();
        let mut accepted = Vec::new();
        let mut failures = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let text = CString::new(name.as_str())?;
            let mut request = Request::default();
            let status = host.call(
                "NVPW_MetricsEvaluator_ConvertMetricNameToMetricEvalRequest",
                &mut Convert {
                    evaluator: init.evaluator,
                    name: text.as_ptr(),
                    request: &mut request,
                    request_size: REQUEST_SIZE,
                    ..Default::default()
                },
            )?;
            if status != 0 {
                failures.push(
                    json!({"metric":name,"status":status,"reason":"metric-name conversion failed"}),
                );
            } else {
                requests.push(request);
                accepted.push(index);
            }
        }
        let mut values = vec![0f64; requests.len()];
        let mut samples = Vec::new();
        let mut bad = Vec::new();
        let mut status_counts = BTreeMap::<i32, usize>::new();
        let mut csv =
            std::io::BufWriter::new(std::fs::File::create(out.join("counter-samples.csv"))?);
        writeln!(csv, "range,start,end,evaluateStatus,{}", names.join(","))?;
        for index in 0..ranges.count {
            let mut time = SampleTime {
                image: data.as_ptr(),
                index,
                ..Default::default()
            };
            let time_status =
                host.call("NVPW_PeriodicSampler_CounterData_GetSampleTime", &mut time)?;
            if time_status != 0 || time.end <= time.start {
                bad.push(json!({"range":index,"status":time_status,"reason":"unavailable/nonpositive sample time"}));
                continue;
            }
            let status = if requests.is_empty() {
                0
            } else {
                host.call(
                    "NVPW_MetricsEvaluator_EvaluateToGpuValues",
                    &mut Evaluate {
                        evaluator: init.evaluator,
                        requests: requests.as_ptr(),
                        count: requests.len(),
                        request_size: REQUEST_SIZE,
                        stride: size_of::<Request>(),
                        image: data.as_ptr(),
                        image_size: data.len(),
                        index,
                        isolated: 0,
                        values: values.as_mut_ptr(),
                        ..Default::default()
                    },
                )?
            };
            if status != 0 {
                *status_counts.entry(status).or_default() += 1;
            }
            let mut row = CounterSample {
                range: index,
                start: time.start,
                end: time.end,
                status,
                values: vec![None; names.len()],
            };
            if status == 0 {
                for (&i, &v) in accepted.iter().zip(&values) {
                    row.values[i] = v.is_finite().then_some(v);
                }
            }
            write!(csv, "{index},{},{},{status}", time.start, time.end)?;
            for value in &row.values {
                write!(csv, ",")?;
                if let Some(v) = value {
                    write!(csv, "{v}")?;
                }
            }
            writeln!(csv)?;
            samples.push(row);
        }
        csv.flush()?;
        let mut summaries = Vec::new();
        for window in windows.all() {
            if let (Some(start), Some(end), Some(_)) =
                (window.start_ns, window.end_ns, window.duration_ns)
            {
                let mut v = aggregate(&samples, start, end, names)?;
                v["windowId"] = json!(window.id);
                summaries.push(v);
            }
        }
        let unavailable = names
            .iter()
            .enumerate()
            .filter(|(i, _)| !samples.iter().any(|s| s.values[*i].is_some()))
            .map(|(_, n)| n)
            .collect::<Vec<_>>();
        Ok(
            json!({"status":if failures.is_empty()&&bad.is_empty()&&status_counts.is_empty()&&unavailable.is_empty(){"decoded"}else{"partial"},
            "chip":chip_name,"library":{"path":dll,"sha256":sha256(&std::fs::read(&dll)?)},"abiProfile":"graphics-host-size-t64-v1",
            "calledFunctions":FUNCTIONS,"requestStructBytes":REQUEST_SIZE,"requestStrideBytes":size_of::<Request>(),"totalRanges":ranges.count,
            "rangeInfo":{"total":info.total,"populated":info.populated,"completed":info.completed},"conversionFailures":failures,"badRanges":bad,
            "evaluationStatusCounts":status_counts,"requestedMetrics":names,"unavailableMetrics":unavailable,"windows":summaries,
            "limitations":["Missing and nonfinite values are null, never zero.","Means are overlap-duration weighted; count sums assume uniform counts within each sample.","Missing coverage is not extrapolated; PCIe counters include profiler traffic."]}),
        )
    })();
    let cleanup = host.checked(
        "NVPW_MetricsEvaluator_Destroy",
        &mut Destroy {
            evaluator: init.evaluator,
            ..Default::default()
        },
    );
    cleanup?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn reviewed_abi_sizes_include_field_padding() {
        assert_eq!(size_of::<Init>(), 16);
        assert_eq!(size_of::<Chip>(), 40);
        assert_eq!(size_of::<Request>(), 16);
        assert_eq!(REQUEST_SIZE, 12);
        assert_eq!(size_of::<Evaluate>(), 96);
        assert_eq!(size_of::<SampleTime>(), 48);
    }
}
