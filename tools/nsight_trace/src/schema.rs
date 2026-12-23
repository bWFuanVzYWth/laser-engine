// SPDX-License-Identifier: GPL-3.0-only
//! 从安装或显式缓存读取 descriptor；不随工具分发 NVIDIA 的 schema。
use crate::{Result, container::slice, sha256, write_json};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, ReflectMessage, Value};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, path::Path};

const PROFILE_10: &[(&str, &str)] = &[
    (
        "Gfx/Messages/Common.proto",
        "2e777bb0f314e51dd7dc9fd34d01ba76674c1bee60171a7b376293d582625d50",
    ),
    (
        "Gfx/Messages/Objects.proto",
        "1af17ecf3d8498babaa89104ed38f8c6b68f325e6abb64c3621827e0f630890b",
    ),
    (
        "Gfx/Messages/EventParameters.proto",
        "25a3af4480554bad0df9f75bed50d81d37b10a30a3b9ea1794b4ad33965678b6",
    ),
    (
        "ShaderProfiler/Messages/Report.proto",
        "1b5b15f5a0d2bd8180577f3e87988563aa6d9e2d46532bbf93872b98884a32d8",
    ),
    (
        "WarpViz.proto",
        "d248c69b587b6c67e8c22c5c485b70ef70e55d0a92498b744ac8ef9b4fc1b0a8",
    ),
];
const PROFILE_11: &[(&str, &str)] = &[
    (
        "Gfx/Messages/Common.proto",
        "04c879d5781540630f47086126787049c647f85c318cd02b77725544998ed6d3",
    ),
    (
        "Gfx/Messages/Objects.proto",
        "1af17ecf3d8498babaa89104ed38f8c6b68f325e6abb64c3621827e0f630890b",
    ),
    (
        "Gfx/Messages/Shader.proto",
        "59f826dc8d55a64f5edf82af156ce98ec16b7ce4c73dcc688d66d88a727653dd",
    ),
    (
        "Gfx/Messages/EventParameters.proto",
        "bf7c12d9284f65e1958fa081d977af99e3eedb1c461be88bf2fe2dc62d29bb3f",
    ),
    (
        "ShaderProfiler/Messages/Report.proto",
        "ea8686c10821abb9846658a345587422259cbd1f502f959938776c93b30faf1a",
    ),
    (
        "ResourceTracking/Messages/ResourceTracking.proto",
        "c4e2d183c436a07ec664491c4c7511f049a6bcc4ddd00ac6d69dd00f7987e76f",
    ),
    (
        "WarpViz.proto",
        "36b246ec86cd74c77961baba09484e658f33064e078d81a9931262594cbe1b5b",
    ),
];
// 2026.4.0 和 2026.4.1 的 WarpViz.proto 仅有构建号默认字符串不同。
const WARP_VIZ_2026_4_0: &str = "1af422e4226a17524c95344045a841f3c14d836f0e25e4135dd94833bfc64ad6";
fn varint(data: &[u8], cursor: &mut usize) -> Result<u64> {
    let mut value = 0;
    for shift in (0..70).step_by(7) {
        let byte = slice(data, *cursor, 1)?[0];
        *cursor += 1;
        if shift == 63 && byte > 1 {
            return Err("protobuf varint overflow".into());
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err("unterminated protobuf varint".into())
}
fn descriptor_at(data: &[u8], start: usize) -> Result<&[u8]> {
    let mut cursor = start;
    while cursor < data.len() {
        let mut next = cursor;
        let key = varint(data, &mut next)?;
        if !matches!(key >> 3, 1..=12 | 14) {
            break;
        }
        match key & 7 {
            0 => {
                varint(data, &mut next)?;
            }
            1 => next = next.checked_add(8).ok_or("descriptor offset overflow")?,
            2 => {
                let size = usize::try_from(varint(data, &mut next)?)?;
                next = next.checked_add(size).ok_or("descriptor length overflow")?;
            }
            5 => next = next.checked_add(4).ok_or("descriptor offset overflow")?,
            _ => break,
        }
        if next > data.len() || next - start > 100_000 {
            break;
        }
        cursor = next;
    }
    Ok(&data[start..cursor])
}

/// 按容器版本校验每个描述符的完整 hash，按依赖顺序装载 schema，并在输出目录保存来源与副本。
pub fn load(
    version: u32,
    host: Option<&Path>,
    cache: Option<&Path>,
    out: &Path,
) -> Result<DescriptorPool> {
    let profile = match version {
        10 => PROFILE_10,
        11 => PROFILE_11,
        _ => return Err("unsupported WRPV schema".into()),
    };
    let mut found = BTreeMap::<String, (Vec<u8>, Option<usize>)>::new();
    let source;
    if let Some(dir) = cache {
        for &(name, _) in profile {
            found.insert(
                name.into(),
                (
                    std::fs::read(dir.join(name.replace('/', "__") + ".pb"))?,
                    None,
                ),
            );
        }
        source = json!({"kind":"explicitDescriptorCache","path":dir});
    } else {
        let path = host
            .ok_or("supply --nsight-host or --schema-dir")?
            .join("Plugins/WarpVizPlugin/WarpVizPlugin.dll");
        let data = std::fs::read(&path)?;
        source = json!({"kind":"embeddedPluginDescriptors","path":path,"bytes":data.len(),"sha256":sha256(&data)});
        for start in 0..data.len().saturating_sub(3) {
            if data[start] != 10 || !(1..=127).contains(&data[start + 1]) {
                continue;
            }
            let n = usize::from(data[start + 1]);
            let Some(name) = data
                .get(start + 2..start + 2 + n)
                .and_then(|x| std::str::from_utf8(x).ok())
            else {
                continue;
            };
            if !profile.iter().any(|(p, ..)| *p == name) {
                continue;
            }
            if let Ok(encoded) = descriptor_at(&data, start)
                && let Ok(d) = prost_types::FileDescriptorProto::decode(encoded)
            {
                if d.name.as_deref() != Some(name) || d.message_type.is_empty() {
                    continue;
                }
                if let Some((old, _)) = found.get(name)
                    && old != encoded
                {
                    return Err(format!("ambiguous descriptor: {name}").into());
                }
                found.insert(name.into(), (encoded.to_vec(), Some(start)));
            }
        }
    }
    let mut pool = DescriptorPool::new();
    let mut evidence = Vec::new();
    for &(name, expected) in profile {
        let (data, offset) = found
            .get(name)
            .ok_or_else(|| format!("missing descriptor: {name}"))?;
        let hash = sha256(data);
        let approved = hash == expected
            || version == 11 && name == "WarpViz.proto" && hash == WARP_VIZ_2026_4_0;
        if !approved {
            return Err(format!("unreviewed descriptor: {name} SHA256={hash}").into());
        }
        pool.add_file_descriptor_proto(prost_types::FileDescriptorProto::decode(data.as_slice())?)?;
        let target = name.replace('/', "__") + ".pb";
        std::fs::write(out.join(&target), data)?;
        evidence.push(json!({"name":name,"sha256":hash,"bytes":data.len(),"sourceOffset":offset,"path":target}));
    }
    write_json(
        &out.join("manifest.json"),
        &json!({"profile":format!("wrpv{version}-reviewed-wire-v1"),"source":source,"descriptors":evidence}),
    )?;
    Ok(pool)
}

/// 解码且逐层拒绝未知字段、缺失 required 字段，避免错误地接受新版 wire 语义。
pub fn trace(pool: &DescriptorPool, data: &[u8]) -> Result<DynamicMessage> {
    let d = pool
        .get_message_by_name("NV.WarpViz.PbTraceData")
        .ok_or("trace descriptor missing")?;
    let m = DynamicMessage::decode(d, data)?;
    validate(&m)?;
    Ok(m)
}
fn validate(m: &DynamicMessage) -> Result<()> {
    fn check(m: &DynamicMessage) -> Result<()> {
        if m.unknown_fields().next().is_some() {
            return Err(format!("unreviewed fields in {}", m.descriptor().full_name()).into());
        }
        for f in m.descriptor().fields() {
            if f.is_required() && !m.has_field(&f) {
                return Err(format!("missing required field {}", f.full_name()).into());
            }
        }
        Ok(())
    }
    check(m)?;
    // 后进先出，逆序入栈以保留第一个错误的位置。
    let mut work: Vec<_> = m.fields().map(|(_, v)| v).collect();
    work.reverse();
    while let Some(v) = work.pop() {
        let base = work.len();
        match v {
            Value::Message(m) => {
                check(m)?;
                work.extend(m.fields().map(|(_, v)| v));
            }
            Value::List(v) => work.extend(v),
            Value::Map(v) => work.extend(v.values()),
            _ => continue,
        }
        work[base..].reverse();
    }
    Ok(())
}

pub(crate) fn field<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a Value> {
    m.fields()
        .find_map(|(f, v)| (f.name() == name).then_some(v))
}
pub(crate) fn message<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a DynamicMessage> {
    match field(m, name)? {
        Value::Message(v) => Some(v),
        _ => None,
    }
}
pub(crate) fn messages<'a>(
    m: &'a DynamicMessage,
    name: &str,
) -> impl Iterator<Item = &'a DynamicMessage> {
    let values = match field(m, name) {
        Some(Value::List(v)) => v.as_slice(),
        _ => &[],
    };
    values.iter().filter_map(|v| match v {
        Value::Message(m) => Some(m),
        _ => None,
    })
}
pub(crate) fn number(m: &DynamicMessage, name: &str) -> Option<u64> {
    match field(m, name)? {
        Value::U64(v) => Some(*v),
        Value::U32(v) => Some(u64::from(*v)),
        Value::I32(v) => u64::try_from(*v).ok(),
        Value::I64(v) => u64::try_from(*v).ok(),
        Value::EnumNumber(v) => u64::try_from(*v).ok(),
        _ => None,
    }
}
pub(crate) fn text<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a str> {
    match field(m, name)? {
        Value::String(v) => Some(v),
        _ => None,
    }
}
pub(crate) fn bytes<'a>(m: &'a DynamicMessage, name: &str) -> &'a [u8] {
    match field(m, name) {
        Some(Value::Bytes(v)) => v,
        _ => &[],
    }
}
pub(crate) fn brief(m: &DynamicMessage) -> Json {
    // 任务和已生成的子结果分开存放，按后序组装，不重复展开消息。
    enum Task<'a> {
        Msg(&'a DynamicMessage),
        Val(&'a Value),
        Done(Json),
        Object(Vec<String>),
        List(usize),
    }
    let mut work = vec![Task::Msg(m)];
    let mut out: Vec<Json> = Vec::new();
    while let Some(task) = work.pop() {
        match task {
            Task::Done(j) => out.push(j),
            Task::Msg(m) => {
                let mut names = Vec::new();
                let base = work.len();
                for (f, v) in m.fields() {
                    names.push(f.name().to_owned());
                    work.push(
                        if let (prost_reflect::Kind::Enum(e), Value::EnumNumber(n)) = (f.kind(), v)
                        {
                            Task::Done(
                                e.get_value(*n)
                                    .map(|e| json!(e.name()))
                                    .unwrap_or_else(|| json!({"unknownEnumNumber":n})),
                            )
                        } else {
                            Task::Val(v)
                        },
                    );
                }
                work.push(Task::Object(names));
                work[base..].reverse();
            }
            Task::Object(names) => {
                let base = out.len() - names.len();
                let object = names.into_iter().zip(out.drain(base..)).collect();
                out.push(object);
            }
            Task::List(n) => {
                let first = out.split_off(out.len() - if n <= 100 { n } else { 5 });
                out.push(if n <= 100 {
                    Json::Array(first)
                } else {
                    json!({"count":n,"first":first})
                });
            }
            Task::Val(Value::Message(m)) => work.push(Task::Msg(m)),
            Task::Val(Value::List(v)) => {
                work.push(Task::List(v.len()));
                work.extend(
                    v.iter()
                        .take(if v.len() <= 100 { 100 } else { 5 })
                        .rev()
                        .map(Task::Val),
                )
            }
            Task::Val(v) => out.push(match v {
                Value::Message(_) | Value::List(_) => unreachable!(),
                Value::Bytes(v) => json!({"bytes":v.len(),"sha256":sha256(v)}),
                Value::Map(v) => json!({"count":v.len()}),
                Value::Bool(v) => json!(v),
                Value::U32(v) => json!(v),
                Value::U64(v) => json!(v),
                Value::I32(v) => json!(v),
                Value::I64(v) => json!(v),
                Value::F32(v) => json!(v),
                Value::F64(v) => json!(v),
                Value::String(v) => json!(v),
                Value::EnumNumber(v) => json!(v),
            }),
        }
    }
    out.pop().unwrap()
}
