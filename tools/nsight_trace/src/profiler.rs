// SPDX-License-Identifier: GPL-3.0-only
//! 使用本机 Nsight Graphics 的离线 GPU Trace 接口读取编译器归因。
//! 只向显式指定的 host 发送固定只读查询，不使用捕获文件中记录的程序路径。
use base64::{Engine as _, engine::general_purpose::STANDARD};
use nsight_trace::{Result, sha256, shaders::validate_spirv, write_json};
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Write as _},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
};

struct Native {
    child: Child,
    output: BufReader<ChildStdout>,
    trace: Value,
}

impl Drop for Native {
    fn drop(&mut self) {
        // 本次分析独占子进程，关闭管道同时释放官方解析器所持有的 trace。
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

impl Native {
    fn open(exe: &Path, path: &Path) -> Result<Self> {
        let mut child = Command::new(exe)
            .args([
                "--profile",
                "native",
                "--transport",
                "stdio",
                "--tool-discovery",
                "flat-detailed",
                "--log-level",
                "error",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().ok_or("missing host stdout")?);
        let mut host = Self {
            child,
            output,
            trace: Value::Null,
        };
        host.rpc("server/discover", json!({}))?;
        let info = host.call("open_trace", json!({"path":path}))?;
        host.trace = info
            .get("trace_id")
            .ok_or("missing native trace id")?
            .clone();
        Ok(host)
    }

    fn rpc(&mut self, method: &str, mut params: Value) -> Result<Value> {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{},
            "io.modelcontextprotocol/clientInfo":{"name":"nsight_trace","version":env!("CARGO_PKG_VERSION")}
        });
        let input = self.child.stdin.as_mut().ok_or("missing host stdin")?;
        let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        writeln!(input, "{request}")?;
        input.flush()?;
        loop {
            let mut line = String::new();
            if self.output.read_line(&mut line)? == 0 {
                return Err("native host closed stdout".into());
            }
            let mut reply: Value = serde_json::from_str(&line)?;
            if reply.get("id").is_none() {
                continue;
            }
            if reply["id"] != 1 || reply.get("error").is_some() {
                return Err(format!("native {method}: {}", reply["error"]).into());
            }
            return Ok(reply["result"].take());
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let mut response = self.rpc(
            "tools/call",
            json!({"name":format!("gpu_trace.{name}"),"arguments":arguments}),
        )?;
        if response["isError"] == true || !response["structuredContent"].is_object() {
            return Err(format!("native {name}: {}", response["content"][0]["text"]).into());
        }
        Ok(response["structuredContent"].take())
    }

    fn query(&mut self, tool: &str, query: &str, mut args: Value) -> Result<Value> {
        args["trace_id"] = self.trace.clone();
        args["device_index"] = json!(0);
        args["query"] = json!(query);
        let result = self.call(tool, args)?;
        if result["query"] != query {
            return Err(format!("missing native {query} result").into());
        }
        Ok(result)
    }
}

fn records(data: &Value) -> Result<&Vec<Value>> {
    let rows = data["records"]
        .as_array()
        .ok_or("missing profiler records")?;
    if data["records_truncated"] == true
        || data["total"]
            .as_u64()
            .is_some_and(|n| n != rows.len() as u64)
    {
        return Err(format!("incomplete native records for {}", data["query"]).into());
    }
    Ok(rows)
}

// 原生 type_index 与原始 per-SM 记录的 reason code 属于不同编号空间。
fn noinst(perf: &Value, index: &Value) -> Option<u64> {
    let reasons = perf["stall_reasons"].as_array()?;
    reasons
        .iter()
        .find(|r| &r["type_index"] == index)
        .map_or(Some(0), |r| r["sample_count"].as_u64())
}

// WRPV v11 的 blob 在 LZ4 之后混淆。通过官方接口取回原始字节码，
// 只凭完整内容去重，不用 shader_module_hash 猜测不同特化是否共享同一模块。
fn bytecode(host: &mut Native, id: u64, file: u64, out: &Path) -> Result<Value> {
    let reply = host.query(
        "get_shader_code",
        "binary",
        json!({
            "kind":"bytecode", "shader_index":id, "file_index":file
        }),
    )?;
    let data = &reply["payload"];
    if data["encoding"] != "base64" {
        return Err("unknown native bytecode encoding".into());
    }
    let bytes = STANDARD.decode(data["data"].as_str().ok_or("missing native bytecode")?)?;
    if data["byte_count"] != bytes.len() {
        return Err("native bytecode length mismatch".into());
    }
    validate_spirv(&bytes)?;
    let digest = sha256(&bytes);
    let relative = format!("shaders/{digest}.spv");
    let dest = out.join(&relative);
    if !dest.exists() {
        std::fs::write(dest, &bytes)?;
    }
    Ok(json!({"fileIndex":file,"sha256":digest,"path":relative,"bytes":bytes.len()}))
}

fn location(node: &Value) -> String {
    let loc = &node["source_location"];
    let file = loc["file_name"]
        .as_str()
        .unwrap_or("?")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("?");
    format!("{}:{}", file, loc["line_number"])
}

fn live_node<'a>(nodes: &'a [Value], key: &Value) -> Result<&'a Value> {
    let index = usize::try_from(key.as_u64().ok_or("invalid live state ordinal")?)?;
    nodes
        .get(index)
        .filter(|n| &n["node_ordinal"] == key)
        .ok_or_else(|| "live state ordinal mismatch".into())
}

pub(super) fn analyze(exe: &Path, path: &Path, out: &Path) -> Result<Value> {
    let mut host = Native::open(exe, path)?;
    let catalog = host.query("get_shader_catalog", "shaders", json!({"limit":10000}))?;
    let types = host.query("get_shader_catalog", "stall_reason_types", json!({}))?;
    let types = records(&types)?;
    let index = types
        .iter()
        .find(|t| t["short_name"] == "NOINST")
        .and_then(|t| t.get("type_index"))
        .ok_or("NoInst metric unavailable")?;
    let state = host.query(
        "get_shader_analysis",
        "live_state_structure",
        json!({"limit":10000}),
    )?;
    let nodes = records(&state)?;
    let roots = state["root_ordinals"]
        .as_array()
        .ok_or("missing live state roots")?;
    let hotspots = host.query(
        "get_shader_profile",
        "hotspots_global",
        json!({"limit":100}),
    )?;
    let mut rows = Vec::new();
    for shader in records(&catalog)? {
        let id = shader["shader_index"]
            .as_u64()
            .ok_or("missing shader index")?;
        let args = json!({"kind":"shader","shader_index":id});
        let perf = host.query("get_shader_profile", "performance", args.clone())?;
        let mix = host.query("get_shader_analysis", "instruction_mix", args)?;
        let mut files = Vec::new();
        for file in 0..shader["intermediate_file_count"].as_u64().unwrap_or(0) {
            files.push(bytecode(&mut host, id, file, out).unwrap_or_else(
                |e| json!({"fileIndex":file,"status":"unavailable","reason":e.to_string()}),
            ));
        }
        rows.push(json!({"shader":shader,"performance":perf["performance"],
            "instructionMix":mix["instruction_mix"],"spirv":files}));
    }
    let rest = host.query(
        "get_shader_profile",
        "performance",
        json!({"kind":"unattributed"}),
    )?;
    // 全部样本均已归因时 host 返回 available=false、performance=null。
    if rest["sample_summary"]["has_unattributed_perf"] != false {
        rows.push(json!({"shader":{"name":"unattributed"},"performance":rest["performance"]}));
    }
    let total = rest["sample_summary"]["total_sample_count"]
        .as_u64()
        .ok_or("missing total samples")?;
    rows.sort_by_key(|r| std::cmp::Reverse(r["performance"]["sample_count"].as_u64()));
    let mut md = String::from(
        "## Shader Profiler\n\n全捕获范围，按样本数列出前十项和所有 raygen。静态指令取自 instruction mix，调用点共用多个上下文时附列各自的调用方。活跃字节不能相加，也不能等同于栈分配或动态 spill。\n\n|编号|着色器|静态指令|样本|占总样本|自身 NoInst|\n|---:|---|---:|---:|---:|---:|\n",
    );
    let mut sum = 0;
    let mut stalled = 0;
    for (i, row) in rows.iter().enumerate() {
        let shader = &row["shader"];
        let perf = &row["performance"];
        let n = perf["sample_count"]
            .as_u64()
            .ok_or("missing shader samples")?;
        let count = noinst(perf, index).ok_or("missing stall reasons")?;
        sum += n;
        stalled += count;
        if n > 0 && (i < 10 || shader["type"] == "raygen") {
            let inst = &row["instructionMix"]["total_instruction_count"];
            writeln!(
                md,
                "|{}|{}|{}|{n}|{:.2}%|{:.2}%|",
                shader["shader_index"],
                shader["name"].as_str().unwrap_or("?").replace('|', "/"),
                inst,
                100. * n as f64 / total as f64,
                100. * count as f64 / n as f64
            )?;
        }
    }
    if total == 0 || sum != total {
        return Err(format!("native shader sample coverage {sum}/{total}").into());
    }
    writeln!(
        md,
        "\n含未归因的 NoInst 为 {stalled}/{total} ({:.2}%)。完整数据见 `shader-profiler.json`。\n\n|编号|调用点|调用上下文|字节|值|\n|---:|---|---|---:|---:|",
        100. * stalled as f64 / total as f64
    )?;
    for root in roots {
        let node = live_node(nodes, root)?;
        writeln!(
            md,
            "|{}|{}|全部|{}|{}|",
            node["shader_index"],
            location(node),
            node["byte_count"],
            node["value_count"]
        )?;
        let contexts = node["children"].as_array().ok_or("missing live contexts")?;
        if contexts.len() < 2 {
            continue;
        }
        for child in contexts {
            let context = live_node(nodes, child)?;
            let stack = context["children"]
                .as_array()
                .ok_or("missing live call stack")?;
            let mut caller = String::from("?");
            for key in stack {
                let entry = live_node(nodes, key)?;
                if entry["is_call_stack_node"] == true {
                    caller = location(entry);
                    break;
                }
            }
            writeln!(
                md,
                "|{}|{}|{}|{}|{}|",
                node["shader_index"],
                location(node),
                caller,
                context["byte_count"],
                context["value_count"]
            )?;
        }
    }
    write_json(
        &out.join("shader-profiler.json"),
        &json!({"deviceIndex":0,"stallReasonTypes":types,
        "shaders":rows,"liveState":nodes,"rootOrdinals":roots,"hotspots":hotspots["records"],"totalSamples":total,"noInstSamples":stalled}),
    )?;
    std::fs::write(out.join("shader-profiler.md"), md)?;
    Ok(
        json!({"status":"decoded","path":"shader-profiler.json","totalSamples":total,"noInstSamples":stalled}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_indices_are_catalog_local() {
        let data = json!({"stall_reasons":[{"type_index":11,"sample_count":2},{"type_index":6,"sample_count":43}]});
        assert_eq!(noinst(&data, &json!(6)), Some(43));
        assert_eq!(noinst(&data, &json!(8)), Some(0));
        assert_eq!(noinst(&Value::Null, &json!(6)), None);
    }

    #[test]
    fn reject_crossed_call_contexts() {
        let nodes = [json!({"node_ordinal":1}), json!({"node_ordinal":0})];
        assert!(live_node(&nodes, &json!(0)).is_err());
        assert!(live_node(&nodes, &json!(2)).is_err());
    }

    #[test]
    fn reject_incomplete_tables() {
        assert!(records(&json!({"records":[],"total":0})).is_ok());
        assert!(records(&json!({"records":[],"total":1})).is_err());
        assert!(records(&json!({"records":[{}],"records_truncated":true})).is_err());
    }
}
